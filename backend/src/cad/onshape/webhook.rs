use super::*;
use axum::{body::Bytes, http::HeaderMap};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::DateTime;
use ring::hmac;

const KEYS: [(&str, &str); 2] = [
    (
        "ONSHAPE_WEBHOOK_SIGNATURE_PRIMARY",
        "x-onshape-webhook-signature-primary",
    ),
    (
        "ONSHAPE_WEBHOOK_SIGNATURE_SECONDARY",
        "x-onshape-webhook-signature-secondary",
    ),
];

pub(crate) fn webhook_routes() -> Router<Arc<Store>> {
    Router::new()
        .route("/api/integrations/onshape", post(receive))
        .layer(DefaultBodyLimit::max(128 * 1024))
}

fn sent_at(input: &str) -> Option<i64> {
    if let Ok(n) = input.parse::<i64>() {
        return Some(if n > 1_000_000_000_000 { n / 1000 } else { n });
    }
    DateTime::parse_from_rfc3339(input)
        .or_else(|_| DateTime::parse_from_str(input, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|dt| dt.timestamp())
}

fn verified(headers: &HeaderMap, body: &[u8], key: impl Fn(&str) -> Option<String>) -> bool {
    let Some(stamp) = headers
        .get("x-onshape-webhook-timestamp")
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    if sent_at(stamp).is_none_or(|s| s.abs_diff(Utc::now().timestamp()) > 300) {
        return false;
    }
    let message = [stamp.as_bytes(), b".", body].concat();
    KEYS.iter().any(|&(name, header)| {
        let Some(secret) = key(name) else {
            return false;
        };
        let Some(signature) = headers
            .get(header)
            .and_then(|v| STANDARD.decode(v.as_bytes()).ok())
        else {
            return false;
        };
        hmac::verify(
            &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
            &message,
            &signature,
        )
        .is_ok()
    })
}

fn enrolled(id: &str) -> bool {
    !id.is_empty()
        && setting("ONSHAPE_WEBHOOK_IDS").is_some_and(|ids| ids.split(',').any(|v| v.trim() == id))
}

async fn receive(
    State(store): State<Arc<Store>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    if !verified(&headers, &body, setting) {
        return Err(ApiError::Forbidden(
            "Invalid Onshape webhook signature or timestamp.",
        ));
    }
    let event: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad("Invalid Onshape notification."))?;
    match required(&event, "event")? {
        // Registration arrives before the operator can enroll the new ID.
        "webhook.register" | "webhook.ping" => return Ok(StatusCode::OK),
        "onshape.model.lifecycle.changed" | "webhook.unregister" => (),
        _ => return Ok(StatusCode::OK),
    }
    if !enrolled(required(&event, "webhookId")?) {
        return Err(ApiError::Forbidden("Unknown Onshape webhook."));
    }
    blocking(move || store.mutate(|d| notify(d, &event))).await?;
    Ok(StatusCode::OK)
}

fn notify(d: &mut Collections, event: &Value) -> Result<Value> {
    let hook = required(event, "webhookId")?;
    let unregister = event["event"] == "webhook.unregister";
    if !unregister {
        for field in ["documentId", "workspaceId", "messageId"] {
            if required(event, field)?.len() > 128 {
                return Err(ApiError::bad("Invalid Onshape event identifier."));
            }
        }
    }
    let receipt = json!(sha(&serde_json::to_vec(&(hook, &event["messageId"]))?));
    // A part edit may change any assembly in the workspace, even with a different element ID.
    let affected: Vec<_> = d["onshapeDocuments"]
        .iter()
        .enumerate()
        .filter_map(|(index, r)| {
            let matches = if unregister {
                r["webhook"]["id"] == hook
            } else {
                r["referenceType"] == "workspace"
                    && r["documentId"] == event["documentId"]
                    && r["workspaceId"] == event["workspaceId"]
                    && !array(&r["webhook"]["receipts"]).contains(&receipt)
            };
            matches.then_some(index)
        })
        .collect();
    for index in affected {
        let row = &mut rows(d, "onshapeDocuments")[index];
        if unregister {
            row["webhook"]["id"] = Value::Null;
            continue;
        }
        let mut recent = array(&row["webhook"]["receipts"]).to_vec();
        recent.insert(0, receipt.clone());
        recent.truncate(128);
        row["webhook"] = json!({"id":hook,"receipts":recent,"pending":true});
        row["lastCadChangeAt"] = json!(now());
    }
    Ok(Value::Null)
}

pub(super) fn dirty(reference: &Value) -> bool {
    reference["webhook"]["pending"] == true
}

pub(crate) fn pending(reference: &Value) -> Option<bool> {
    (enrolled(text(&reference["webhook"]["id"]))
        && KEYS.iter().any(|&(name, _)| setting(name).is_some()))
    .then(|| dirty(reference))
}

fn due(reference: &Value, state: Option<bool>) -> bool {
    let checked = sent_at(text(&reference["lastBomCheckedAt"]));
    match state {
        Some(false) => checked.is_none_or(|ts| Utc::now().timestamp().abs_diff(ts) >= 7 * 86400),
        _ => reference["referenceType"] == "workspace" || checked.is_none(),
    }
}

pub(crate) fn scheduled_due(reference: &Value) -> bool {
    due(reference, pending(reference))
}

pub(super) fn checked(d: &mut Collections, started: &Value, finished: &str) -> Result<()> {
    let index = d["onshapeDocuments"]
        .position(required(started, "id")?)
        .ok_or(ApiError::Missing)?;
    let row = &mut rows(d, "onshapeDocuments")[index];
    row["lastBomCheckedAt"] = json!(finished);
    // A change observed after the import began must survive publication of its snapshot.
    if dirty(row) && row["webhook"]["receipts"][0] == started["webhook"]["receipts"][0] {
        row["webhook"]["pending"] = json!(false);
    }
    Ok(())
}

pub(super) fn public_reference(reference: &Value) -> Value {
    let mut visible = reference.clone();
    if let Some(fields) = visible.as_object_mut() {
        fields.remove("webhook");
        fields.insert("cadPending".to_owned(), json!(pending(reference)));
    }
    visible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_binds_time_and_exact_bytes_and_supports_rotation() {
        let raw = br#"{"event":"webhook.register"}"#;
        let key = |name: &str| (name == KEYS[1].0).then(|| "rotation".to_owned());
        let headers = |stamp: i64| {
            let stamp = stamp.to_string();
            let payload = format!("{stamp}.{}", std::str::from_utf8(raw).unwrap());
            let tag = hmac::sign(
                &hmac::Key::new(hmac::HMAC_SHA256, b"rotation"),
                payload.as_bytes(),
            );
            let mut h = HeaderMap::new();
            h.insert("x-onshape-webhook-timestamp", stamp.parse().unwrap());
            h.insert(KEYS[1].1, STANDARD.encode(tag.as_ref()).parse().unwrap());
            h
        };
        let current = headers(Utc::now().timestamp_millis());
        assert!(verified(&current, raw, key));
        assert!(!verified(&current, b"{}", key));
        assert!(!verified(&current, raw, |_| None));
        assert!(!verified(&headers(Utc::now().timestamp() - 360), raw, key));
    }

    #[test]
    fn concurrent_change_survives_import_and_replayed_notifications_do_not_spend_quota() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.redb");
        let store = Store::open(&path, None).unwrap();
        let event = |id: &str| {
            json!({
                "event":"onshape.model.lifecycle.changed","webhookId":"hook","documentId":"doc",
                "workspaceId":"active","elementId":"child","messageId":id
            })
        };
        store.mutate(|d| {
            rows(d,"onshapeDocuments").push(json!({"id":"robot","documentId":"doc","workspaceId":"active","elementId":"top","referenceType":"workspace"}));
            rows(d,"onshapeDocuments").push(json!({"id":"other","documentId":"doc","workspaceId":"other","referenceType":"workspace"}));
            rows(d,"onshapeDocuments").push(json!({"id":"pinned","documentId":"doc","referenceType":"version"}));
            rows(d,"onshapeSnapshots").push(json!({"id":"saved","item":{"onshapeDocumentRefId":"robot"},"bom":true,"expires":Utc::now().timestamp()+300}));
            notify(d,&event("first"))
        }).unwrap();
        let snapshot = store.read().unwrap();
        let started = &snapshot.data["onshapeDocuments"][0];
        assert_eq!(
            plan(&snapshot.data, started, "bom", None).unwrap().estimate["callsEstimated"],
            1
        );
        assert!(dirty(started));
        assert!(
            snapshot.data["onshapeDocuments"]
                .iter()
                .skip(1)
                .all(|r| !dirty(r))
        );
        store
            .mutate(|d| {
                notify(d, &event("second"))?;
                checked(d, started, &now())?;
                Ok(Value::Null)
            })
            .unwrap();
        drop(snapshot);
        drop(store);
        let store = Store::open(&path, None).unwrap();
        let next = store.read().unwrap();
        let current = &next.data["onshapeDocuments"][0];
        assert!(dirty(current));
        store
            .mutate(|d| {
                checked(d, current, &now())?;
                notify(d, &event("first"))?;
                notify(d, &event("second"))?;
                let clean = &d["onshapeDocuments"][0];
                assert!(!dirty(clean));
                assert_eq!(plan(d, clean, "bom", None)?.estimate["callsEstimated"], 0);
                assert!(!due(clean, Some(false)));
                assert!(due(clean, None));
                assert!(public_reference(clean).get("webhook").is_none());
                assert!(d["onshapeBudget"].is_empty());
                rows(d, "onshapeDocuments")[0]["lastBomCheckedAt"] = json!("2020-01-01T00:00:00Z");
                assert!(due(&d["onshapeDocuments"][0], Some(false)));
                notify(d, &json!({"event":"webhook.unregister","webhookId":"hook"}))?;
                assert!(d["onshapeDocuments"][0]["webhook"]["id"].is_null());
                Ok(Value::Null)
            })
            .unwrap();
    }
}
