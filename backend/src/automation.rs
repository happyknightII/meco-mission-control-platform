mod github;
pub(crate) use github::github_routes;
// Project schedules are private. Calendar records still go through the ordinary planning command.
use crate::{
    ApiError::{Bad, Conflict, Forbidden, Internal},
    Result, Store,
    auth::Identity,
    blocking,
    records::*,
    scope::field,
    store::{Collections, rows},
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::Method,
    routing::get,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Notify;

const TABLE: &str = "meetingAutomation";
static WAKE: Notify = Notify::const_new();

pub(crate) fn routes() -> Router<Arc<Store>> {
    Router::new().route("/api/projects/{id}/meeting-automation", get(read).put(save))
}

fn enabled(key: &str) -> bool {
    std::env::var(key).as_deref() == Ok("1")
}
// Calendar credentials belong only to the host and are scoped by project ID.
fn google(project: &str) -> Option<Value> {
    let settings: Value = serde_json::from_str(&std::env::var("MC_GOOGLE_CALENDARS").ok()?).ok()?;
    let entry = settings.get(project)?;
    ["clientId", "clientSecret", "refreshToken", "calendarId"]
        .iter()
        .all(|k| text(entry, k).is_ok())
        .then(|| entry.clone())
}

fn current<'a>(d: &'a Collections, project: &str) -> Option<&'a Value> {
    d[TABLE].iter().find(|r| r["id"] == project)
}
fn can_edit(d: &Collections, user: &Identity, project: &Value) -> bool {
    user.is_mentor()
        && user.member_id.as_ref().is_some_and(|id| {
            d["members"].iter().any(|m| {
                m["id"] == *id && m["role"] == user.role && active(m, &project["seasonId"])
            })
        })
}
fn view(d: &Collections, user: &Identity, project: &str) -> Result<Value> {
    let project_row = find(d, "projects", &json!(project))?;
    let edit = can_edit(d, user, project_row);
    let r = current(d, project).unwrap_or(&Value::Null);
    let pending = find(d, "onshapeDocuments", &r["documentRefId"])
        .ok()
        .filter(|doc| doc["projectId"] == project)
        .and_then(crate::cad::onshape::pending);
    let mut data = json!({"revision":r["revision"],"canEdit":edit,"enabled":r["enabled"]==true,
        "privateCalendarAvailable":edit && google(project).is_some(),"privateCalendar":r["privateCalendar"]==true,"cadPending":pending,
        "timeZone":field(r,"timeZone"),"calendarUrl":if edit {field(r,"calendarUrl")}else{""},
        "all":r["all"]==true,"documentRefId":r["documentRefId"],"codex":r["codex"]==true,
        "codexAvailable":enabled("MC_MEETING_CODEX"),"lastCheckedAt":r["lastCheckedAt"],
        "error":r["error"],"imported":arr(&r["imports"]).len(),"cadStatus":r["cadStatus"],
        "brief":r["brief"],"recap":r["recap"]});
    if !enabled("MC_MEETING_WORKER") {
        data["canEdit"] = json!(false);
    }
    Ok(data)
}
async fn read(
    State(store): State<Arc<Store>>,
    Extension(user): Extension<Identity>,
    Path(project): Path<String>,
) -> Result<Json<Value>> {
    Ok(Json(view(&store.read()?.data, &user, &project)?))
}

fn configure(d: &mut Collections, user: &Identity, project: &str, mut v: Value) -> Result<Value> {
    if !can_edit(d, user, find(d, "projects", &json!(project))?) {
        return Err(Forbidden("Active project lead or mentor required."));
    }
    fields(
        &mut v,
        &[
            "enabled",
            "revision",
            "timeZone",
            "calendarUrl",
            "privateCalendar",
            "all",
            "documentRefId",
            "codex",
        ],
    )?;
    let old = current(d, project).cloned().unwrap_or(Value::Null);
    if v.get("revision") != Some(&old["revision"]) {
        return Err(Conflict("Meeting settings changed. Reload before saving."));
    }
    if !["all", "enabled", "codex"]
        .iter()
        .all(|k| v[k].is_boolean())
        || !v["calendarUrl"].is_string()
    {
        return Err(Bad("Invalid meeting settings."));
    }
    let zone = text(&v, "timeZone")?;
    if zone.len() > 96
        || zone.contains("..")
        || zone.starts_with('/')
        || !zone
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-/+".contains(&c))
        || !std::path::Path::new("/usr/share/zoneinfo")
            .join(zone)
            .is_file()
    {
        return Err(Bad("Choose a valid time zone."));
    }
    let url = field(&v, "calendarUrl");
    if v.get("privateCalendar").is_some_and(|v| !v.is_boolean()) {
        return Err(Bad("Invalid calendar choice."));
    }
    if v["privateCalendar"] == true
        && (!url.is_empty() || v["enabled"] == true && google(project).is_none())
    {
        return Err(Bad("Choose one configured calendar."));
    }
    if !url.is_empty() {
        let public = url
            .strip_prefix("https://calendar.google.com/calendar/ical/")
            .and_then(|s| s.strip_suffix("/public/basic.ics"));
        if !public.is_some_and(|id| {
            !id.is_empty()
                && id.len() <= 512
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_@%.-+".contains(&c))
        }) {
            return Err(Bad(
                "Use the public Google iCal address. Private links are not accepted.",
            ));
        }
    }
    if v["enabled"] == true {
        if v["codex"] == true && !enabled("MC_MEETING_CODEX") {
            return Err(Bad("Codex drafting is disabled on this host."));
        }
        if !v["documentRefId"].is_null() {
            let doc = find(d, "onshapeDocuments", &v["documentRefId"])?;
            if doc["projectId"] != project || !doc["elementId"].is_string() {
                return Err(Bad("Choose an assembly saved in this project."));
            }
        }
    }
    let mut saved = json!({"id":project,"revision":uuid(),"memberId":user.member_id,
        "imports":old["imports"],"lastDraftStart":old["lastDraftStart"],"brief":null,"recap":old["recap"],"cadStatus":null});
    v.as_object_mut().unwrap().remove("revision");
    merge(&mut saved, v)?;
    if old.is_null() {
        rows(d, TABLE).push(saved.clone())
    } else {
        replace(d, TABLE, &saved)?
    }
    audit(
        d,
        user,
        if old.is_null() { "create" } else { "update" },
        "meeting_automation",
        &json!({"id":project,"projectId":project,"title":if saved["enabled"]==true{"Build preparation enabled"}else{"Build preparation paused"}}),
    );
    view(d, user, project)
}
async fn save(
    State(store): State<Arc<Store>>,
    Extension(user): Extension<Identity>,
    Path(project): Path<String>,
    Json(v): Json<Value>,
) -> Result<Json<Value>> {
    if store.directory().is_none() || !enabled("MC_MEETING_WORKER") {
        return Err(Forbidden("Meeting automation is unavailable here."));
    }
    let data = blocking(move || store.mutate(|d| configure(d, &user, &project, v))).await?;
    WAKE.notify_one();
    Ok(Json(data))
}

fn actor(d: &Collections, c: &Value) -> Result<Identity> {
    let m = find(d, "members", &c["memberId"])?;
    let user = Identity {
        account_id: "meeting-automation".into(),
        auth_provider: "automation".into(),
        name: "Build preparation".into(),
        email: String::new(),
        picture: None,
        hosted_domain: String::new(),
        role: field(m, "role").to_owned(),
        member_id: Some(text(m, "id")?.into()),
        task_subteam_ids: vec![],
        is_public_demo: false,
    };
    if !can_edit(d, &user, find(d, "projects", &c["id"])?) {
        return Err(Forbidden("Automation owner is no longer authorized."));
    }
    Ok(user)
}

fn scheduled_input(d: &Collections, config: &Value) -> Value {
    let project = &config["id"];
    let is_target = |v: &&Value| v["projectId"] == *project;
    let tasks = d["tasks"].iter().filter(is_target).collect::<Vec<_>>();
    let ids = tasks
        .iter()
        .map(|t| field(t, "id"))
        .collect::<std::collections::HashSet<_>>();
    let external = arr(&config["imports"])
        .iter()
        .map(|r| field(r, "id"))
        .collect::<std::collections::HashSet<_>>();
    let native = d["meetings"]
        .iter()
        .filter(|m| {
            m["meetingType"] == "build"
                && contains(&m["projectIds"], project)
                && !external.contains(field(m, "id"))
        })
        .collect::<Vec<_>>();
    let logs=d["workLogs"].iter().filter(|log|ids.contains(field(log,"taskId"))).map(|l|
        json!({"id":l["id"],"taskId":l["taskId"],"notes":l["notes"],"date":l["date"],"recordType":l["recordType"],"sourceReference":l["sourceReference"]})).collect::<Vec<_>>();
    json!({"config":config,"native":native,"snapshot":{"projects":[{"id":project}],"tasks":tasks,"workLogs":logs,
        "risks":d["risks"].iter().filter(is_target).collect::<Vec<_>>(),
        "qaRequests":d["qaRequests"].iter().filter(is_target).collect::<Vec<_>>()}})
}

fn worker(input: Value) -> Result<Value> {
    let mut child = Command::new("timeout")
        .args([
            "--kill-after=5s",
            "125s",
            "node",
            "scripts/meeting-sync/worker.mjs",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let write = serde_json::to_writer(child.stdin.take().ok_or(Internal)?, &input);
    let output = child.wait_with_output()?;
    write?;
    if !output.status.success() {
        return Err(Conflict(
            "Calendar or brief unavailable. Last successful records retained.",
        ));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn time(v: &Value) -> Option<i64> {
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|dt| dt.timestamp_millis())
}
fn reconcile(
    d: &mut Collections,
    c: &Value,
    result: &Value,
    user: &Identity,
    now_ms: i64,
) -> Result<Value> {
    let mut links = Vec::new();
    let mut prior = arr(&c["imports"])
        .iter()
        .map(|v| (field(v, "key"), v))
        .collect::<HashMap<_, _>>();
    for entry in arr(&result["imported"]) {
        let key = text(entry, "key")?;
        let mut fields = json!({"title":entry["title"],"location":entry["location"],"startAt":entry["startAt"],
            "endAt":entry["endAt"],"meetingType":"build","projectIds":[c["id"]]});
        let (method, id) = if let Some(existing) = prior.remove(key) {
            let row = find(d, "meetings", &existing["id"]).map_err(|_| {
                Conflict("A linked meeting was removed locally. Review calendar settings.")
            })?;
            if !matches_fields(row, &existing["fields"]) {
                return Err(Conflict(
                    "A linked meeting changed locally. Review it before syncing.",
                ));
            }
            if existing["fields"] == fields {
                links.push(existing.clone());
                continue;
            }
            (Method::PATCH, field(existing, "id"))
        } else {
            (Method::POST, "")
        };
        let saved = crate::planning::calendar_change(d, user, id, method, fields.clone())?;
        for (k, v) in fields.as_object_mut().ok_or(Internal)? {
            *v = saved["item"][k].clone();
        }
        links.push(json!({"id":saved["item"]["id"],"key":key,"fields":fields}));
    }
    // A successful authoritative feed can retire only untouched, unused future meetings.
    for link in prior.values() {
        let Ok(meeting) = find(d, "meetings", &link["id"]) else {
            continue;
        };
        if time(&meeting["startAt"]).is_none_or(|t| t <= now_ms) {
            continue;
        }
        if field(c, "calendarUrl").is_empty() && c["privateCalendar"] != true {
            links.push((*link).clone());
            continue;
        }
        if !matches_fields(meeting, &link["fields"])
            || !field(meeting, "description").is_empty()
            || ["rsvpsYes", "rsvpsMaybe", "openSignIns"]
                .iter()
                .any(|k| meeting[k].as_u64().unwrap_or(0) > 0)
        {
            return Err(Conflict("Calendar removal conflicts with local changes."));
        }
        crate::planning::calendar_change(d, user, field(link, "id"), Method::DELETE, json!({}))?;
    }
    Ok(Value::Array(links))
}
fn matches_fields(row: &Value, fields: &Value) -> bool {
    fields
        .as_object()
        .is_some_and(|map| map.iter().all(|(k, v)| row[k] == *v))
}

fn valid(d: &Collections, c: &Value) -> bool {
    current(d, field(c, "id"))
        .is_some_and(|row| row["enabled"] == true && row["revision"] == c["revision"])
}

async fn run(store: Arc<Store>, config: Value) -> Result<()> {
    let source = store.read()?;
    if !valid(&source.data, &config) {
        return Ok(());
    }
    actor(&source.data, &config)?;
    if config["codex"] == true && !enabled("MC_MEETING_CODEX") {
        return Err(Conflict("Codex disabled. Review meeting settings."));
    }
    let job = config.clone();
    let db = store.clone();
    let next = blocking(move || {
        let mut input = scheduled_input(&source.data, &job);
        if job["privateCalendar"] == true {
            input["google"] = google(field(&job, "id"))
                .ok_or(Conflict("Private calendar access unavailable."))?;
        }
        let result = worker(input)?;
        db.mutate(|d| {
            if !valid(d, &job) {
                return Ok(Value::Null);
            }
            let user = actor(d, &job)?;
            for table in ["meetings", "workLogs", "tasks", "risks", "qaRequests"] {
                if !d[table].same(&source.data[table]) {
                    return Err(Conflict(
                        "Work changed during preparation. Retrying on the next check.",
                    ));
                }
            }
            let mut saved = job.clone();
            saved["imports"] = reconcile(d, &job, &result, &user, Utc::now().timestamp_millis())?;
            if let Some(cache) = result.get("calendarCache") {
                saved["calendarCache"] = cache.clone();
            }
            if let Some(start) = result.get("lastDraftStart") {
                saved["lastDraftStart"] = start.clone();
            }
            saved["brief"] = result["brief"].clone();
            if let Some(recap) = result.get("recap") {
                saved["recap"] = recap.clone()
            }
            saved["lastCheckedAt"] = json!(now());
            saved["error"] = saved["cadError"].clone();
            replace(d, TABLE, &saved)?;
            Ok(result["next"].clone())
        })
    })
    .await?;
    if let Some(start) = next.as_i64()
        && let Some(doc) = config["documentRefId"].as_str()
    {
        let ws = store.read()?;
        let d = &ws.data;
        if !valid(d, &config) || !(1..=1_800_000).contains(&(start - Utc::now().timestamp_millis()))
        {
            return Ok(());
        }
        let user = actor(d, &config)?;
        let reference = find(d, "onshapeDocuments", &config["documentRefId"])?;
        if reference["projectId"] != config["id"] {
            return Err(Conflict("Assembly no longer belongs to the project."));
        }
        let recent = d["onshapeRuns"].iter().map(|r| &r["item"]).any(|run| {
            run["onshapeDocumentRefId"] == doc
                && matches!(field(run, "syncLevel"), "bom" | "deep_release")
                && time(&run["completedAt"])
                    .is_some_and(|at| Utc::now().timestamp_millis() - at < 7_200_000)
        });
        if recent || !crate::cad::onshape::scheduled_due(reference) {
            return Ok(());
        }
        let (_, Json(response)) = crate::cad::onshape::import(
            State(store.clone()),
            Extension(user),
            Json(json!({"documentRefId":doc,"syncLevel":"bom","maxCalls":2})),
        )
        .await?;
        blocking(move || {
            store.mutate(|d| {
                if valid(d, &config) {
                    let index = d[TABLE].position(field(&config, "id")).ok_or(Internal)?;
                    let row = &mut rows(d, TABLE)[index];
                    let result = &response["result"];
                    row["cadStatus"] = json!(format!(
                        "{} · {} calls",
                        field(result, "status"),
                        result["callsUsed"]
                    ));
                    row["lastRunId"] = result["importRunId"].clone();
                    row["cadError"] = result["stoppedReason"].clone();
                    row["error"] = row["cadError"].clone();
                }
                Ok(Value::Null)
            })
        })
        .await?;
    }
    Ok(())
}

pub(crate) fn start(store: Arc<Store>) {
    if !enabled("MC_MEETING_WORKER") {
        return;
    }
    tokio::spawn(async move {
        loop {
            let Ok(ws) = store.read() else { return };
            for c in ws.data[TABLE].iter().filter(|c| c["enabled"] == true) {
                if let Err(error) = run(store.clone(), c.clone()).await {
                    let message = match error {
                        Bad(s) | Conflict(s) | Forbidden(s) => s,
                        _ => "Build preparation failed. Check project access and the worker.",
                    };
                    let db = store.clone();
                    let config = c.clone();
                    let _ = blocking(move || {
                        db.mutate(|d| {
                            if valid(d, &config) {
                                let index =
                                    d[TABLE].position(field(&config, "id")).ok_or(Internal)?;
                                let r = &mut rows(d, TABLE)[index];
                                r["error"] = json!(message);
                                r["lastCheckedAt"] = json!(now());
                            }
                            Ok(Value::Null)
                        })
                    })
                    .await;
                }
            }
            tokio::select! {
                _=tokio::time::sleep(Duration::from_secs(300))=>{},
                _=WAKE.notified()=>{}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_moves_preserve_identity_and_cancellations_protect_local_edits() {
        let store = Store::tutorial().unwrap();
        let user = Identity::test("mentor", None);
        let mut config = json!({"id":"project-robot-2026","calendarUrl":"feed"});
        let mut feed = json!({"imported":[{"key":"build","title":"Robot build","location":"Shop",
            "startAt":"2030-01-01T12:00:00Z","endAt":"2030-01-01T14:00:00Z"}]});
        let apply = |c: &Value, f: &Value| store.mutate(|d| reconcile(d, c, f, &user, 0));
        config["imports"] = apply(&config, &feed).unwrap();
        let id = config["imports"][0]["id"].clone();
        feed["imported"][0]["startAt"] = json!("2030-01-01T13:00:00Z");
        config["imports"] = apply(&config, &feed).unwrap();
        assert_eq!(config["imports"][0]["id"], id);
        assert_eq!(apply(&config, &feed).unwrap(), config["imports"]);
        let cancel = json!({"imported":[]});
        store
            .mutate(|d| {
                crate::planning::calendar_change(
                    d,
                    &user,
                    id.as_str().unwrap(),
                    Method::PATCH,
                    json!({"location":"Lab"}),
                )
            })
            .unwrap();
        assert!(matches!(apply(&config, &feed), Err(Conflict(_))));
        assert!(matches!(apply(&config, &cancel), Err(Conflict(_))));
        store
            .mutate(|d| {
                crate::planning::calendar_change(
                    d,
                    &user,
                    id.as_str().unwrap(),
                    Method::PATCH,
                    json!({"location":"Shop"}),
                )
            })
            .unwrap();
        assert_eq!(apply(&config, &cancel).unwrap(), json!([]));
        assert!(find(&store.read().unwrap().data, "meetings", &id).is_err());
    }
}
