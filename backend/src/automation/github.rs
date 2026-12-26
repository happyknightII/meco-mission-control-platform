use super::*;
use axum::{body::Bytes, http::HeaderMap, routing::post};
use ring::hmac;

pub(crate) fn github_routes() -> Router<Arc<Store>> {
    Router::new().route("/api/integrations/github", post(deliver))
}

fn verify(secret: &str, signature: &str, body: &[u8]) -> Result<()> {
    let reject = Forbidden("Invalid GitHub delivery.");
    let Some(hex) = signature.strip_prefix("sha256=") else {
        return Err(reject);
    };
    if hex.len() != 64 || !hex.is_ascii() || secret.len() < 32 {
        return Err(reject);
    }
    let mut bytes = [0; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
            .map_err(|_| Forbidden("Invalid GitHub delivery."))?;
    }
    hmac::verify(
        &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
        body,
        &bytes,
    )
    .map_err(|_| reject)
}

async fn deliver(
    State(store): State<Arc<Store>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>> {
    let secret = std::env::var("MC_GITHUB_WEBHOOK_SECRET")
        .map_err(|_| Forbidden("Integration disabled."))?;
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
    verify(&secret, header("x-hub-signature-256"), &body)?;
    if header("x-github-event") != "pull_request" {
        return Ok(Json(json!({"ignored":true})));
    }
    let event: Value =
        serde_json::from_slice(&body).map_err(|_| Bad("Invalid GitHub delivery."))?;
    let pr = &event["pull_request"];
    if event["action"] != "closed" || pr["merged"] != true {
        return Ok(Json(json!({"ignored":true})));
    }
    let tasks = field(pr, "body")
        .lines()
        .filter_map(|s| s.trim().strip_prefix("MC-Task:").map(str::trim))
        .collect::<Vec<_>>();
    let task = match tasks.as_slice() {
        [] => return Ok(Json(json!({"ignored":true}))),
        [id] if !id.is_empty() => id.to_string(),
        _ => return Err(Bad("Specify one MC-Task.")),
    };
    let repo = text(&event["repository"], "full_name")?;
    let mappings: Value =
        serde_json::from_str(&std::env::var("MC_GITHUB_REPOSITORIES").unwrap_or_default())
            .map_err(|_| Forbidden("No repository configured."))?;
    let project = mappings[repo]
        .as_str()
        .ok_or(Forbidden("Repository unavailable."))?
        .to_string();
    let number = event["number"]
        .as_u64()
        .ok_or(Bad("Missing pull request number."))?;
    let date = DateTime::parse_from_rfc3339(text(pr, "merged_at")?)
        .map_err(|_| Bad("Missing merge date."))?
        .date_naive()
        .to_string();
    let url = format!("https://github.com/{repo}/pull/{number}");
    let input = json!({"taskId":task,"sourceReference":url,"recordType":"source-evidence","dateBasis":"source","date":date,
        "hours":null,"participantIds":[],"notes":format!("Merged {repo}#{number}. Verify on the robot.")});
    blocking(move || store.mutate(|d| record(d, &project, input)))
        .await
        .map(Json)
}

fn record(d: &mut Collections, project: &str, input: Value) -> Result<Value> {
    let config = current(d, project)
        .filter(|c| c["enabled"] == true)
        .ok_or(Forbidden("Project preparation disabled."))?;
    if find(d, "tasks", &input["taskId"])?.get("projectId") != Some(&config["id"]) {
        return Err(Forbidden("Task outside repository project."));
    }
    let mut user = actor(d, config)?;
    user.account_id = "github-automation".into();
    user.name = "GitHub merge".into();
    let saved = crate::tasks::add_log(d, &user, "", input)?;
    let recorded = saved["_existing"] != true;
    if recorded {
        rows(d, "actions")[0]["message"] = json!("GitHub merge recorded as source evidence");
    }
    Ok(json!({"recorded":recorded}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signature_covers_raw_body() {
        let secret = "this-is-a-test-key-of-at-least-32-bytes";
        let tag = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
            b"payload",
        );
        let signature = format!(
            "sha256={}",
            tag.as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(verify(secret, &signature, b"payload").is_ok());
        assert!(verify(secret, &signature, b"altered").is_err());
        assert!(verify(secret, "", b"payload").is_err());
    }
    #[test]
    fn replay_keeps_one_source_without_attesting_work_or_qa() {
        let store = Store::tutorial().unwrap();
        let project = "project-robot-2026";
        let id = json!("swerve-sensor-bundle");
        let input = json!({"taskId":id,"sourceReference":"https://github.com/team/robot/pull/18",
            "recordType":"source-evidence","dateBasis":"source","date":"2026-12-01","hours":null,
            "participantIds":[],"notes":"Verify on the robot."});
        store
            .mutate(|d| {
                rows(d, TABLE)
                    .push(json!({"id":project,"enabled":true,"memberId":"demo-member-5"}));
                let before = find(d, "tasks", &id)?.clone();
                let count = d["workLogs"].len();
                assert_eq!(record(d, project, input.clone())?["recorded"], true);
                assert_eq!(record(d, project, input.clone())?["recorded"], false);
                assert_eq!(d["workLogs"].len(), count + 1);
                let after = find(d, "tasks", &id)?;
                assert_eq!(after["status"], before["status"]);
                assert_eq!(
                    after["actualHours"].as_f64(),
                    before["actualHours"].as_f64()
                );
                assert!(record(d, "unlinked", input.clone()).is_err());
                Ok(Value::Null)
            })
            .unwrap();
    }
}
