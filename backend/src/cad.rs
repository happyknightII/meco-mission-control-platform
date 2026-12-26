mod media;
pub(crate) mod onshape;
mod review;
mod step;

use crate::{
    ApiError, Result, Store,
    auth::Identity,
    blocking,
    store::{Collections, Rows, audit, rows},
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

type Params = HashMap<String, String>;
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn normalized(name: &str) -> String {
    name.replace('&', " and ")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase()
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}
fn required<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(ApiError::bad("Required text field is missing."))
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn find<'a>(items: &'a Rows, key: &str) -> Result<&'a Value> {
    items
        .iter()
        .find(|item| item["id"] == key)
        .ok_or(ApiError::Missing)
}
fn sha(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}
fn limit(key: &str, default: usize, max: usize) -> usize {
    setting(key)
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0 && *n <= max)
        .unwrap_or(default)
}
fn require_external(store: &Store) -> Result<&std::path::Path> {
    store.directory().ok_or(ApiError::Forbidden(
        "External services are unavailable in tutorials.",
    ))
}

fn mentor(user: &Identity) -> Result<()> {
    if user.is_mentor() {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "Mentor permission required for CAD changes.",
        ))
    }
}

pub fn routes() -> Router<Arc<Store>> {
    Router::new()
        .route("/api/media/presign-upload", post(media::presign))
        .route("/api/media/presign-video-upload", post(media::presign))
        .merge(step::routes())
        .merge(review::routes())
        .merge(onshape::routes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    fn app(root: &std::path::Path) -> Router {
        routes()
            .layer(Extension(Identity::test("mentor", None)))
            .with_state(Arc::new(
                Store::open(&root.join("store.redb"), None).unwrap(),
            ))
    }
    async fn request(app: &Router, path: &str, body: Value, expected: u16) -> Value {
        let method = if body.is_null() { "GET" } else { "POST" };
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(
            status,
            expected,
            "{path} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    #[tokio::test]
    async fn link_only_creates_an_auditable_job_without_external_calls() {
        let dir = tempfile::tempdir().unwrap();
        let api = app(dir.path());
        let doc = request(
            &api,
            "/api/onshape/document-refs",
            json!({"url":"https://cad.onshape.com/documents/doc/v/version/e/assembly"}),
            201,
        )
        .await;
        let run = request(
            &api,
            "/api/onshape/import-runs",
            json!({"documentRefId":doc["item"]["id"],"syncLevel":"link_only"}),
            201,
        )
        .await;
        assert_eq!(run["result"]["callsUsed"], 0);
        let overview = request(&api, "/api/onshape/overview", Value::Null, 200).await;
        assert_eq!(overview["syncJobs"][0]["id"], run["result"]["syncJobId"]);
        assert_eq!(overview["snapshots"], json!([]));
    }

    #[tokio::test]
    async fn cached_import_survives_restart_and_stale_prices_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.redb");
        let store = Store::open(&path, None).unwrap();
        store.mutate(|d| {
            rows(d,"onshapeDocuments").push(json!({"id":"robot","documentId":"doc","workspaceId":"work","referenceType":"workspace","elementId":"assembly"}));
            rows(d,"onshapeSnapshots").push(json!({"id":"metadata","item":{"id":"metadata","onshapeDocumentRefId":"robot","label":"Robot"},"bom":false,"expires":Utc::now().timestamp()+300}));
            rows(d,"onshapeSnapshots").push(json!({"id":"saved","item":{"id":"saved","onshapeDocumentRefId":"robot","label":"Robot"},"bom":true,"expires":Utc::now().timestamp()+300}));
            Ok(Value::Null)
        }).unwrap();
        drop(store);
        let api = app(dir.path());
        let estimate = "/api/onshape/import-estimate?documentRefId=robot&syncLevel=bom";
        let post = "/api/onshape/import-runs";
        let input = json!({"documentRefId":"robot","syncLevel":"bom","maxCalls":0});
        assert_eq!(
            request(&api, estimate, Value::Null, 200).await["item"]["callsEstimated"],
            0
        );
        let run = request(&api, post, input.clone(), 201).await;
        assert_eq!(run["result"]["snapshotId"], "saved");
        assert_eq!(run["result"]["callsUsed"], 0);
        drop(api);
        let store = Store::open(&path, None).unwrap();
        store
            .mutate(|d| {
                rows(d, "onshapeSnapshots")[1]["expires"] = json!(0);
                Ok(Value::Null)
            })
            .unwrap();
        drop(store);
        let api = app(dir.path());
        assert_eq!(
            request(&api, estimate, Value::Null, 200).await["item"]["callsEstimated"],
            1
        );
        request(&api, post, input, 409).await;
        drop(api);
        let store = Store::open(&path, None).unwrap();
        store
            .mutate(|d| {
                rows(d, "onshapeBudget")
                    .push(json!({"callsUsedThisYear":u32::MAX,"updatedAt":now()}));
                Ok(Value::Null)
            })
            .unwrap();
        drop(store);
        let api = app(dir.path());
        assert_eq!(
            request(&api, estimate, Value::Null, 200).await["item"]["budgetAllowsSync"],
            false
        );
        request(
            &api,
            post,
            json!({"documentRefId":"robot","syncLevel":"bom"}),
            409,
        )
        .await;
        let overview = request(&api, "/api/onshape/overview", Value::Null, 200).await;
        assert_eq!(overview["snapshots"].as_array().unwrap().len(), 2);
        assert_eq!(overview["importRuns"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn student_cannot_mutate_cad_or_onshape() {
        let dir = tempfile::tempdir().unwrap();
        let api = routes()
            .layer(Extension(Identity::test("student", None)))
            .with_state(Arc::new(
                Store::open(&dir.path().join("reader.redb"), None).unwrap(),
            ));
        for path in [
            "/api/cad/step-imports",
            "/api/cad/snapshots/any/finalize",
            "/api/cad/mapping-rules",
            "/api/onshape/document-refs",
            "/api/onshape/import-runs",
        ] {
            request(&api, path, json!({}), 403).await;
        }
    }

    #[tokio::test]
    async fn review_before_finalize_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let api = app(dir.path());
        let step = "ISO-10303-21;DATA;#1=PRODUCT('Root','');#2=PRODUCT('Base','');#3=PRODUCT('Bolt','');#4=NEXT_ASSEMBLY_USAGE_OCCURRENCE('','','',#1,#2);#5=NEXT_ASSEMBLY_USAGE_OCCURRENCE('','','',#2,#3);ENDSEC;END-ISO-10303-21;";
        let imported = request(
            &api,
            "/api/cad/step-imports",
            json!({"fileName":"robot.step","fileText":step}),
            201,
        )
        .await;
        let base = format!("/api/cad/snapshots/{}", text(&imported["snapshot"]["id"]));
        let tree = request(&api, &format!("{base}/tree"), Value::Null, 200).await;
        let child = &tree["rootNodes"][0]["children"][0]["id"];
        request(&api, &format!("{base}/finalize"), json!({}), 409).await;
        request(
            &api,
            &format!("{base}/hierarchy-review/apply"),
            json!({"decisions":[{"nodeId":child,"targetKind":"IGNORE","status":"CONFIRMED"}]}),
            200,
        )
        .await;
        request(&api, &format!("{base}/finalize"), json!({}), 409).await;
        let review = request(&api, &format!("{base}/hierarchy-review"), Value::Null, 200).await;
        let issues = array(&review["unresolved"]);
        assert!(
            issues
                .iter()
                .any(|i| i["code"] == "cad_part_outside_mapped_hierarchy")
        );
        assert!(issues.iter().any(|i| i["code"] == "cad_part_match_missing"));
        let part = &review["partMatchProposals"][0]["cadPartDefinitionSourceId"];
        request(&api,&format!("{base}/hierarchy-review/apply"),json!({
            "decisions":[{"nodeId":child,"targetKind":"SUBSYSTEM"}],
            "partMatchConfirmations":[{"cadPartDefinitionSourceId":part,"targetPartDefinitionId":null}]
        }),200).await;
        request(&api, &format!("{base}/finalize"), json!({}), 200).await;
        drop(api);
        let reopened = app(dir.path());
        let snapshot = request(&reopened, &base, Value::Null, 200).await;
        assert_eq!(snapshot["item"]["status"], "finalized");
        let second = step.replace(
            "ENDSEC;",
            "#6=NEXT_ASSEMBLY_USAGE_OCCURRENCE('','','',#2,#3);ENDSEC;",
        );
        let imported = request(
            &reopened,
            "/api/cad/step-imports",
            json!({"fileName":"robot.step","fileText":second}),
            201,
        )
        .await;
        let base = format!("/api/cad/snapshots/{}", text(&imported["snapshot"]["id"]));
        let diff = request(&reopened, &format!("{base}/diff"), Value::Null, 200).await;
        assert_eq!(diff["quantityChangedPartGroups"][0]["previousQuantity"], 1);
        assert_eq!(diff["quantityChangedPartGroups"][0]["currentQuantity"], 2);
        let mappings = request(&reopened, &format!("{base}/mappings"), Value::Null, 200).await;
        let group = array(&mappings["items"])
            .iter()
            .find(|m| m["kind"] == "part_instance_group")
            .unwrap();
        assert_eq!(array(&group["sourceIds"]).len(), 2);
        let hierarchy = request(
            &reopened,
            &format!("{base}/hierarchy-review"),
            Value::Null,
            200,
        )
        .await;
        assert_eq!(
            hierarchy["root"]["children"][0]["partSummary"]["totalQuantity"],
            2
        );
        assert_eq!(
            hierarchy["partMatchProposals"][0]["parentHierarchyName"],
            "Base"
        );
    }
}
