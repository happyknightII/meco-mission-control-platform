use super::*;
use url::Url;
mod oauth;
mod webhook;
pub(crate) use webhook::{pending, scheduled_due, webhook_routes};

pub(super) fn routes() -> Router<Arc<Store>> {
    let mut api = Router::new()
        .route("/api/onshape/document-refs", get(read).post(link))
        .route("/api/onshape/import-runs", get(read).post(import))
        .route("/api/onshape/oauth/authorization-url", post(oauth::start))
        .route("/api/onshape/oauth/callback", get(oauth::callback))
        .route("/api/onshape/oauth/refresh", post(oauth::refresh));
    for path in [
        "overview",
        "budget",
        "oauth/health",
        "import-estimate",
        "sync-jobs",
        "sync-jobs/{id}",
        "sync-jobs/{id}/issues",
        "warnings",
        "import-runs/{id}",
        "snapshots",
        "parts",
        "cad-tree",
    ] {
        api = api.route(&format!("/api/onshape/{path}"), get(read));
    }
    api
}

fn parse(raw: &str) -> Result<Value> {
    let bad = || ApiError::bad("Invalid Onshape document URL.");
    let url = Url::parse(raw).map_err(|_| bad())?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|s| s == "onshape.com" || s.ends_with(".onshape.com"))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(bad());
    }
    let parts = url.path_segments().ok_or_else(bad)?.collect::<Vec<_>>();
    let after = |s: &str| {
        parts
            .windows(2)
            .find(|v| v[0] == s)
            .map(|v| v[1])
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            })
    };
    let document = after("documents").ok_or_else(bad)?;
    let mode = [("w", "workspace"), ("m", "microversion"), ("v", "version")]
        .into_iter()
        .find(|(k, _)| after(k).is_some())
        .ok_or_else(bad)?;
    let element = after("e");
    let errors = if element.is_none() {
        vec!["Element ID missing. Assembly sync requires an element."]
    } else {
        Vec::new()
    };
    let mut result = json!({"ok":true,"originalUrl":raw,"documentId":document,"elementId":element,"referenceType":mode.1,"errors":errors});
    result[format!("{}Id", mode.1)] = json!(after(mode.0));
    Ok(result)
}

async fn link(
    State(store): State<Arc<Store>>,
    Extension(user): Extension<Identity>,
    Json(input): Json<Value>,
) -> Result<(StatusCode, Json<Value>)> {
    mentor(&user)?;
    let parsed = parse(required(&input, "url")?)?;
    let mut item = parsed.clone();
    let time = now();
    let label = input["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| parsed["elementId"].as_str())
        .unwrap_or(text(&parsed["documentId"]));
    item["id"] = json!(id());
    item["label"] = json!(label);
    item["createdAt"] = json!(time);
    item["updatedAt"] = json!(time);
    item["parsedUrlJson"] = parsed.clone();
    item["createdBy"] = json!(user.member_id.as_ref().unwrap_or(&user.account_id));
    let result = blocking(move || {
        store.mutate(|d| {
            for (key, table) in [
                ("projectId", "projects"),
                ("seasonId", "seasons"),
                ("subsystemId", "subsystems"),
                ("mechanismId", "mechanisms"),
            ] {
                if !input[key].is_null() {
                    find(&d[table], text(&input[key]))?;
                }
                item[key] = input[key].clone();
            }
            rows(d, "onshapeDocuments").insert(0, item.clone());
            Ok(json!({"item":item,"parse":parsed,"warnings":parsed["errors"]}))
        })
    })
    .await?;
    Ok((StatusCode::CREATED, Json(result)))
}

// Serialize the shared provider connection, without blocking ordinary workspace writes.
static IMPORT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct ImportPlan {
    cached_id: Option<Value>,
    label: Value,
    metadata: bool,
    bom: bool,
    estimate: Value,
}

fn plan(
    d: &Collections,
    reference: &Value,
    level: &str,
    submission: Option<&Value>,
) -> Result<ImportPlan> {
    if !matches!(level, "link_only" | "shallow" | "bom" | "deep_release") {
        return Err(ApiError::bad("Invalid Onshape sync level."));
    }
    let immutable = reference["referenceType"] != "workspace";
    let mut warnings = Vec::new();
    if !immutable && level != "link_only" {
        warnings.push("workspace_reference_not_immutable")
    }
    if reference["elementId"].is_null() {
        warnings.push("missing_element_id")
    }
    let mut snapshots = d["onshapeSnapshots"]
        .iter()
        .filter(|s| s["item"]["onshapeDocumentRefId"] == reference["id"])
        .peekable();
    let previous = snapshots.peek().copied();
    let cached = if matches!(level, "bom" | "shallow") {
        let now = Utc::now().timestamp();
        snapshots.find(|s| {
            if level == "shallow" {
                s["metadata"] == true
                    && (immutable || s["metadataExpires"].as_i64().unwrap_or_default() > now)
            } else {
                s["bom"] == true
                    && (immutable
                        || (!webhook::dirty(reference)
                            && s["expires"].as_i64().unwrap_or_default() > now))
            }
        })
    } else {
        None
    };
    let cache = if level == "link_only" {
        "not_required"
    } else if cached.is_some() {
        "hit"
    } else {
        "miss"
    };
    // A BOM refresh only needs the existing display label, not a second provider read.
    let label = previous
        .map(|s| &s["item"]["label"])
        .unwrap_or(&reference["label"])
        .clone();
    let metadata = cache == "miss" && (level != "bom" || previous.is_none());
    let bom = cache == "miss" && level != "shallow";
    let calls = u64::from(metadata) + u64::from(bom);
    let usage = budget(d);
    let blocked = blocked_by(&usage, calls);
    if let Some(input) = submission {
        let max_calls = input
            .get("maxCalls")
            .map(|v| {
                v.as_u64()
                    .ok_or(ApiError::bad("maxCalls must be a nonnegative integer."))
            })
            .transpose()?;
        if let Some((_, message)) = blocked {
            return Err(ApiError::Conflict(message));
        }
        if max_calls.is_some_and(|limit| calls > limit) {
            return Err(ApiError::Conflict(
                "Onshape call estimate increased. Review the new estimate.",
            ));
        }
    }
    if let Some((reason, _)) = blocked {
        warnings.push(reason);
    }
    Ok(ImportPlan {
        cached_id: cached.map(|s| s["id"].clone()),
        label,
        metadata,
        bom,
        estimate: json!({"documentRefId":reference["id"],"syncLevel":level,"callsEstimated":calls,"allowCached":level!="deep_release","requireFresh":level=="deep_release","immutableReference":immutable,
        "referenceType":reference["referenceType"],"cacheStatus":cache,"perSyncSoftBudget":usage["perSyncSoftBudget"],"budgetAllowsSync":blocked.is_none(),"warnings":warnings, "retryAfterUntil":usage["retryAfterUntil"]}),
    })
}

fn blocked_by(usage: &Value, calls: u64) -> Option<(&'static str, &'static str)> {
    if calls == 0 {
        return None;
    }
    if usage["providerBlockedAt"].is_string() {
        return Some((
            "provider_quota_exhausted",
            "Onshape annual quota exhausted.",
        ));
    }
    if usage["retryAfterUntil"].is_string() {
        return Some((
            "provider_rate_limited",
            "Onshape rate limit reached. Retry after the reported cooldown.",
        ));
    }
    let fits = [
        ("callsUsedToday", "dailySoftBudget"),
        ("callsUsedThisYear", "annualCallBudget"),
    ]
    .into_iter()
    .all(|(used, cap)| {
        calls
            <= usage[cap]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(usage[used].as_u64().unwrap_or(0))
    });
    (!fits).then_some((
        "local_call_budget_exceeded",
        "Onshape call budget exceeded.",
    ))
}

// Commit before sending, so a disconnect or restart cannot silently reuse quota.
fn charge_attempt(d: &mut Collections) -> Result<Value> {
    let mut usage = budget(d);
    if let Some((_, message)) = blocked_by(&usage, 1) {
        return Err(ApiError::Conflict(message));
    }
    for key in ["callsUsedToday", "callsUsedThisMonth", "callsUsedThisYear"] {
        usage[key] = json!(usage[key].as_u64().unwrap_or(0) + 1);
    }
    usage["updatedAt"] = json!(now());
    *rows(d, "onshapeBudget") = vec![usage].into();
    Ok(Value::Null)
}

fn configured_cap(key: &str, default: u32) -> u32 {
    setting(key).map_or(default, |v| v.parse().unwrap_or(0))
}

fn budget(d: &Collections) -> Value {
    let mut value=d["onshapeBudget"].first().cloned().unwrap_or_else(||json!({"id":"onshape","organizationId":null,"planType":"unknown","monthlyCallBudget":null,"perSyncSoftBudget":25,
        "callsUsedToday":0,"callsUsedThisMonth":0,"callsUsedThisYear":0,"warningThresholdPercent":70,"hardStopThresholdPercent":90,"lastRateLimitRemaining":null,"lastResetAt":null,"createdAt":now(),"updatedAt":now()}));
    value["annualCallBudget"] = json!(configured_cap("ONSHAPE_ANNUAL_CALL_BUDGET", 2000));
    value["dailySoftBudget"] = json!(configured_cap("ONSHAPE_DAILY_CALL_BUDGET", 100));
    let stamp = Utc::now();
    let date = stamp.to_rfc3339();
    if let Ok(until) = chrono::DateTime::parse_from_rfc3339(text(&value["retryAfterUntil"]))
        && until <= stamp
    {
        value["retryAfterUntil"] = Value::Null;
    }
    if let Ok(at) = chrono::DateTime::parse_from_rfc3339(text(&value["providerBlockedAt"]))
        && let Some(resumed) = setting("ONSHAPE_QUOTA_RESUMED_AT")
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(&v).ok())
        && at < resumed
        && resumed <= stamp
    {
        value["providerBlockedAt"] = Value::Null;
    }
    for (field, prefix) in [
        ("callsUsedToday", 10),
        ("callsUsedThisMonth", 7),
        ("callsUsedThisYear", 4),
    ] {
        if !text(&value["updatedAt"]).starts_with(&date[..prefix]) {
            value[field] = json!(0);
        }
    }
    value
}

fn record_stop(d: &mut Collections, status: u16, retry_after: Option<&str>) {
    let mut usage = budget(d);
    if status == 402 {
        usage["providerBlockedAt"] = json!(now());
    } else {
        let stamp = Utc::now();
        let until = retry_after
            .and_then(|s| {
                s.parse::<i64>()
                    .ok()
                    .and_then(chrono::TimeDelta::try_seconds)
                    .and_then(|delta| stamp.checked_add_signed(delta))
                    .or_else(|| {
                        chrono::DateTime::parse_from_rfc2822(s)
                            .ok()
                            .map(|dt| dt.to_utc())
                    })
            })
            .filter(|dt| *dt > stamp)
            .unwrap_or(stamp + chrono::TimeDelta::minutes(1));
        usage["retryAfterUntil"] = json!(until.to_rfc3339());
    }
    *rows(d, "onshapeBudget") = vec![usage].into();
}

async fn read(
    State(store): State<Arc<Store>>,
    Extension(user): Extension<Identity>,
    uri: Uri,
    key: Option<Path<String>>,
    Query(q): Query<Params>,
) -> Result<Json<Value>> {
    let ws = store.read()?;
    blocking(move||{
        let d=&ws.data;
        let path=uri.path().trim_start_matches("/api/onshape/");
        let docs=&d["onshapeDocuments"];
        let runs=&d["onshapeRuns"];
        let snapshots=&d["onshapeSnapshots"];
        let applies=|r:&Value|q.get("documentRefId").is_none_or(|s|r["onshapeDocumentRefId"]==*s);
        let selected=snapshots.iter().find(|s|applies(&s["item"])&&q.get("snapshotId").is_none_or(|v|s["id"]==*v));
        // A metadata check must not hide the assembly in the default tree.
        let latest=selected.and_then(|first| {
            if q.contains_key("snapshotId") || first["bom"] == true { return Some(first); }
            snapshots.iter().find(|s|s["bom"] == true && s["item"]["onshapeDocumentRefId"] == first["item"]["onshapeDocumentRefId"]).or(Some(first))
        });
        let part=|k:&str|latest.map(|s|array(&s[k])).unwrap_or_default();
        let field=|k:&str|runs.iter().map(|r|&r[k]).filter(|r|applies(r)&&q.get("status").is_none_or(|v|r["status"]==*v)).collect::<Vec<_>>();
        let listed=snapshots.iter().map(|s|&s["item"]).filter(|s|applies(s)).collect::<Vec<_>>();
        let warnings=||runs.iter().filter(|r|q.get("importRunId").is_none_or(|id|r["id"]==*id)&&q.get("syncJobId").is_none_or(|id|r["job"]["id"]==*id)).flat_map(|r|array(&r["warnings"])).filter(|r|q.get("severity").is_none_or(|v|r["severity"]==*v)&&q.get("snapshotId").is_none_or(|v|r["snapshotId"]==*v)).collect::<Vec<_>>();
        let result=match path{
            "overview"=>{
                let health=oauth::health(d,&user);
                json!({"connection":{"authMode":"oauth","baseUrl":oauth::base(),"configured":health["connected"]==true||health["clientConfigured"]==true,"credentialReference":setting("ONSHAPE_CREDENTIAL_REFERENCE"),"oauth":health,"lastError":null},
                "documentRefs":docs.iter().map(webhook::public_reference).collect::<Vec<_>>(),"importRuns":field("item"),"syncJobs":field("job"),"snapshots":listed,"latestSnapshot":latest.map(|s| &s["item"]),
                "assemblyNodes":part("nodes"),"partDefinitions":part("parts"),"partInstances":part("instances"),"warnings":warnings(),"budget":budget(d)})
            }
            "budget"=>json!({"item":budget(d)}),
            "oauth/health"=>json!({"item":oauth::health(d,&user)}),
            "document-refs"=>json!({"items":docs.iter().map(webhook::public_reference).collect::<Vec<_>>()}),
            "import-estimate"=>{
                let document=find(docs,q.get("documentRefId").ok_or(ApiError::bad("Missing document reference."))?)?;
                json!({"item":plan(d,document,q.get("syncLevel").map(String::as_str).unwrap_or(""),None)?.estimate})
            }
            "import-runs"=>json!({"items":field("item")}),
            "sync-jobs"=>json!({"items":field("job")}),
            "snapshots"=>json!({"items":listed}),
            "cad-tree"=>json!({"snapshotId":latest.map(|s|&s["id"]),"items":part("nodes")}),
            "parts"=>json!({"snapshotId":latest.map(|s|&s["id"]),"partDefinitions":part("parts"),"partInstances":part("instances")}),
            "warnings"=>json!({"items":warnings()}),
            _=>{
                let Path(key)=key.ok_or(ApiError::Missing)?;
                let is_job=path.starts_with("sync-jobs/");
                let field=if is_job{"job"}else{"item"};
                let run=runs.iter().find(|r|r[field]["id"]==key).ok_or(ApiError::Missing)?;
                let related=listed.iter().filter(|s|s["id"]==run["item"]["rawSummaryJson"]["snapshotId"]).collect::<Vec<_>>();
                if path.ends_with("/issues"){
                    json!({"items":array(&run["warnings"]).iter().filter(|w|q.get("severity").is_none_or(|s|w["severity"]==*s)).collect::<Vec<_>>()})
                }else{
                    json!({"item":run[field],"importRun":run["item"],"issues":run["warnings"],"warnings":run["warnings"],"requestLogs":run["logs"],"snapshots":related})
                }
            }
        };
        Ok(Json(result))
    }).await
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Value>,
    parts: Vec<Value>,
    instances: Vec<Value>,
    definitions: HashMap<String, String>,
}
fn property_value<'a>(v: &'a Value, keys: &[&str]) -> &'a Value {
    fn scalar(v: &Value) -> &Value {
        if v.is_object() {
            for key in ["value", "displayValue", "computedValue", "name"] {
                if !v[key].is_null() {
                    return &v[key];
                }
            }
        }
        v
    }
    for bag in [
        v,
        &v["properties"],
        &v["values"],
        &v["cells"],
        &v["otherProperties"],
        &v["itemSource"],
        &v["partSource"],
        &v["source"],
    ] {
        for key in keys {
            if let Some(value) = bag
                .get(*key)
                .map(scalar)
                .filter(|v| !v.is_null() && *v != "")
            {
                return value;
            }
        }
        for cell in array(bag) {
            let label = ["columnId", "propertyId", "key", "name", "label", "header"]
                .into_iter()
                .find_map(|k| cell[k].as_str())
                .unwrap_or_default();
            if keys.iter().any(|k| k.eq_ignore_ascii_case(label)) {
                return scalar(scalar(cell));
            }
        }
    }
    &Value::Null
}

fn property<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
    text(property_value(v, keys))
}

// Flat native assemblies reference their parent by instance ID and may arrive out of order.
fn normalize_root(mut root: Value) -> Result<Value> {
    if !array(&root["instances"])
        .iter()
        .any(|v| v["parentId"].is_string())
    {
        return Ok(root);
    }
    let items = root["instances"].take();
    let mut children: HashMap<&str, Vec<&Value>> = HashMap::new();
    let mut ids = HashSet::new();
    let input = array(&items);
    if input.len() > 12000 {
        return Err(ApiError::bad("Onshape row limit exceeded."));
    }
    for item in input {
        if let Some(id) = item["id"].as_str()
            && !ids.insert(id)
        {
            return Err(ApiError::bad("Duplicate Onshape instance."));
        }
    }
    for item in input {
        let parent = text(&item["parentId"]);
        children
            .entry(if ids.contains(parent) { parent } else { "" })
            .or_default()
            .push(item);
    }
    fn nest(
        parent: &str,
        groups: &mut HashMap<&str, Vec<&Value>>,
        depth: usize,
    ) -> Result<Vec<Value>> {
        if depth > 40 {
            return Err(ApiError::bad("Onshape assembly too deep."));
        }
        let mut nodes = Vec::new();
        for item in groups.remove(parent).unwrap_or_default() {
            let mut node = item.clone();
            let key = text(&node["id"]);
            if !key.is_empty() && groups.contains_key(key) {
                node["children"] = Value::Array(nest(key, groups, depth + 1)?);
            }
            nodes.push(node);
        }
        Ok(nodes)
    }
    root["instances"] = Value::Array(nest("", &mut children, 0)?);
    if !children.is_empty() {
        return Err(ApiError::bad("Cyclic Onshape parent chain."));
    }
    Ok(root)
}

impl Graph {
    // IDs and timestamps are local. Hash content and source relationships independently of row order.
    fn fingerprint(&self) -> Result<String> {
        let sources: HashMap<_, _> = self
            .nodes
            .iter()
            .chain(&self.parts)
            .map(|row| (text(&row["id"]), (&row["instancePath"], &row["sourceId"])))
            .collect();
        let mut hashes = Vec::new();
        for row in self.nodes.iter().chain(&self.parts).chain(&self.instances) {
            let mut normalized = row.clone();
            let fields = normalized.as_object_mut().ok_or(ApiError::Internal)?;
            fields.remove("id");
            fields.remove("createdAt");
            for key in ["parentAssemblyNodeId", "cadPartDefinitionId"] {
                if let Some(link) = row[key].as_str() {
                    fields.insert(
                        key.to_owned(),
                        json!(sources.get(link).ok_or(ApiError::Internal)?),
                    );
                }
            }
            hashes.push(sha(&serde_json::to_vec(&normalized)?));
        }
        hashes.sort_unstable();
        Ok(sha(hashes.concat().as_bytes()))
    }

    fn add(
        &mut self,
        ref_id: &Value,
        node: &Value,
        parent: Option<&str>,
        path: &str,
        depth: usize,
    ) -> Result<()> {
        if depth > 40 || self.nodes.len() + self.instances.len() > 12000 || path.len() > 2048 {
            return Err(ApiError::bad("Onshape graph exceeded limits."));
        }
        let uid = id();
        let name = property(
            node,
            &[
                "name",
                "Name",
                "partName",
                "Part Name",
                "partId",
                "elementId",
            ],
        );
        let name = if name.is_empty() {
            "Onshape assembly"
        } else {
            name
        };
        let path = format!("{path}/{name}");
        let scope = |key: &str| {
            property_value(node, &[key])
                .as_str()
                .unwrap_or(text(&ref_id[key]))
        };
        let document = scope("documentId");
        let element = scope("elementId");
        let version = scope("versionId");
        let micro = property_value(node, &["microversionId", "documentMicroversion", "mvid"])
            .as_str()
            .unwrap_or(text(&ref_id["microversionId"]));
        let occurrence = property(node, &["occurrenceId", "instanceId", "itemId", "id"]);
        let source = if occurrence.is_empty() {
            format!("{path}:{}", self.nodes.len() + self.instances.len())
        } else {
            occurrence.to_owned()
        };
        let mut row = json!({"id":uid,"sourceId":source,"documentId":document,"elementId":element,"instancePath":path,
            "assemblyInstanceId":source,"parentAssemblyNodeId":parent,"name":name,"normalizedName":name.to_lowercase(),"createdAt":now(),"metadataJson":{}});
        let children = ["children", "instances", "items", "rows"]
            .iter()
            .find_map(|key| node[*key].as_array());
        if depth == 0
            || children.is_some_and(|c| !c.is_empty())
            || property(node, &["type", "partType"]).eq_ignore_ascii_case("assembly")
        {
            row["inferredType"] = json!(if depth == 0 {
                "master_assembly"
            } else {
                "subassembly"
            });
            self.nodes.push(row);
            for child in children.into_iter().flatten() {
                self.add(ref_id, child, Some(&uid), &path, depth + 1)?
            }
        } else {
            let part_id = property(node, &["partId", "partNumber", "Part Number", "id"]);
            let identity = format!(
                "part:{document}:{element}:{version}:{micro}:{}:{}",
                if part_id.is_empty() { name } else { part_id },
                property(node, &["configuration"])
            );
            let definition=self.definitions.entry(identity.clone()).or_insert_with(||{
                let key=id();
                self.parts.push(json!({"id":key,"sourceId":identity,"documentId":document,"elementId":element,"versionId":version,"microversionId":micro,
                    "name":name,"normalizedName":name.to_lowercase(),"partNumber":property(node,&["partNumber","Part Number"]),"material":property(node,&["material","Material"]),
                    "partId":part_id,"configuration":node["configuration"],"customPropertiesJson":node["properties"],"createdAt":now()}));
                key
            });
            row["cadPartDefinitionId"] = json!(definition);
            row["partId"] = json!(part_id);
            let quantity = property_value(node, &["quantity", "Quantity", "qty", "Qty", "QTY"]);
            row["quantity"] = json!(
                quantity
                    .as_u64()
                    .or_else(|| text(quantity).parse().ok())
                    .unwrap_or(1)
                    .max(1)
            );
            row["suppressed"] = node["suppressed"].clone();
            row["configuration"] = node["configuration"].clone();
            row["transformJson"] = node["transform"].clone();
            self.instances.push(row);
        }
        Ok(())
    }
}

fn refresh_unchanged(
    d: &mut Collections,
    reference: &Value,
    fingerprint: &str,
    checked_at: &str,
) -> Option<Value> {
    let index = d["onshapeSnapshots"]
        .iter()
        .position(|s| s["item"]["onshapeDocumentRefId"] == reference["id"] && s["bom"] == true)?;
    if d["onshapeSnapshots"][index]["fingerprint"] != fingerprint {
        return None;
    }
    let matched = &mut rows(d, "onshapeSnapshots")[index];
    matched["expires"] = json!(Utc::now().timestamp() + 300);
    matched["item"]["checkedAt"] = json!(checked_at);
    Some(matched["id"].clone())
}

pub(crate) async fn import(
    State(store): State<Arc<Store>>,
    Extension(user): Extension<Identity>,
    Json(input): Json<Value>,
) -> Result<(StatusCode, Json<Value>)> {
    mentor(&user)?;
    require_external(&store)?;
    let _guard = IMPORT.lock().await;
    let ws = store.read()?;
    let reference = find(
        &ws.data["onshapeDocuments"],
        required(&input, "documentRefId")?,
    )?
    .clone();
    let level = required(&input, "syncLevel")?.to_owned();
    let ImportPlan {
        cached_id: prior,
        mut label,
        metadata,
        bom,
        estimate,
    } = plan(&ws.data, &reference, &level, Some(&input))?;
    drop(ws);
    let hit = prior.is_some();
    let run = id();
    let started = now();
    let mut logs = vec![];
    let mut graph = Graph::default();
    let mut failure = None;
    if metadata || bom {
        let document = required(&reference, "documentId")?;
        let mut endpoints = Vec::new();
        if metadata {
            endpoints.push(format!("/api/v10/documents/{document}"));
        }
        if bom {
            let element = required(&reference, "elementId")?;
            let (mode, key) = match text(&reference["referenceType"]) {
                "version" => ("v", "versionId"),
                "workspace" => ("w", "workspaceId"),
                _ => ("m", "microversionId"),
            };
            endpoints.push(format!(
                "/api/v10/assemblies/d/{document}/{mode}/{}/e/{element}/bom",
                text(&reference[key])
            ));
        }
        for endpoint in endpoints {
            let before = now();
            let request = match oauth::prepare(store.clone(), &endpoint).await {
                Ok(req) => req,
                Err(_) => {
                    failure = Some("Onshape connection unavailable. Check the credentials.");
                    break;
                }
            };
            let ledger = store.clone();
            blocking(move || ledger.mutate(charge_attempt)).await?;
            let response = request.send().await;
            let status = response.as_ref().ok().map(|r| r.status().as_u16());
            let retry_after = response
                .as_ref()
                .ok()
                .and_then(|r| r.headers().get(header::RETRY_AFTER))
                .and_then(|h| h.to_str().ok())
                .map(str::to_owned);
            let result = oauth::decode(response).await;
            logs.push(json!({"id":id(),"importRunId":run,"endpoint":endpoint,"method":"GET","usedCache":false,"requestStartedAt":before,"requestCompletedAt":now(),
                "statusCode":status,"responseHeadersJson":{"retry-after":retry_after}}));
            let Ok(data) = result else {
                failure = Some(match status {
                    Some(402) => "Onshape annual quota exhausted.",
                    Some(429) => "Onshape rate limit reached. Try again later.",
                    _ => "Onshape sync failed. Check the connection and document access.",
                });
                break;
            };
            if endpoint.ends_with("/bom") {
                let root = data
                    .get("rootAssembly")
                    .or_else(|| data.get("bomTable"))
                    .unwrap_or(&data);
                if !["children", "instances", "items", "rows"]
                    .iter()
                    .any(|k| root[*k].is_array())
                {
                    failure = Some("Onshape returned an unsupported assembly structure.");
                    break;
                }
                if normalize_root(root.clone())
                    .and_then(|root| graph.add(&reference, &root, None, "", 0))
                    .is_err()
                {
                    failure = Some("Onshape returned an invalid assembly graph.");
                    break;
                }
            } else if let Some(name) = data["name"]
                .as_str()
                .or_else(|| data["document"]["name"].as_str())
            {
                label = json!(name)
            }
        }
    }
    let code = if failure.is_some() {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::CREATED
    };
    let result = blocking(move || {
        let fingerprint = (bom && failure.is_none()).then(|| graph.fingerprint()).transpose()?;
        store.mutate(|d| {
            let finished = now();
            let calls = logs.len();
            if let Some(last) = logs.last()
                && let Some(status @ (402 | 429)) = last["statusCode"].as_u64() {
                record_stop(d, status as u16, last["responseHeadersJson"]["retry-after"].as_str());
            }
            let mut snapshot = prior;
            if level == "bom" && let Some(digest) = fingerprint.as_deref() {
                snapshot = refresh_unchanged(d,&reference,digest,&finished);
            }
            let unchanged = !hit && snapshot.is_some();
            if snapshot.is_none() && level != "link_only" && failure.is_none() {
                let uid = id();
                let previous = d["onshapeSnapshots"].iter()
                    .find(|s|s["item"]["onshapeDocumentRefId"] == reference["id"] && s["bom"] == bom);
                let mut item = json!({
                    "id":uid, "onshapeDocumentRefId":reference["id"], "importRunId":run, "label":label,
                    "hasBom":bom, "checkedAt":finished, "createdBy":user.account_id, "createdAt":finished,
                    "source":if level=="deep_release" {"manufacturing_release"} else {"manual_snapshot"},
                    "notes":null, "previousSnapshotId":previous.map(|s|&s["id"])
                });
                for key in ["documentId","workspaceId","versionId","microversionId","elementId","projectId","seasonId","subsystemId","mechanismId"] {
                    item[key]=reference[key].clone()
                }
                for row in graph.nodes.iter_mut().chain(&mut graph.parts).chain(&mut graph.instances) {
                    row["snapshotId"] = json!(uid)
                }
                let expires = Utc::now().timestamp()+300;
                rows(d,"onshapeSnapshots").insert(0,json!({
                    "id":uid, "item":item, "bom":bom, "fingerprint":fingerprint, "metadata":metadata,
                    "metadataExpires":metadata.then_some(expires), "expires":expires,
                    "nodes":graph.nodes, "parts":graph.parts, "instances":graph.instances
                }));
                snapshot = Some(json!(uid));
            }
            if bom && failure.is_none() {
                webhook::checked(d, &reference, &finished)?;
            }
            let saved=snapshot.as_ref().and_then(|uid|d["onshapeSnapshots"].iter().find(|s|s["id"]==*uid));
            let count=|key:&str|saved.map_or(0,|s|array(&s[key]).len());
            let status=if failure.is_some() {"failed"} else {"completed"};
            let actor=user.member_id.as_ref().unwrap_or(&user.account_id);
            let job=id();
            let mut warnings:Vec<_>=array(&estimate["warnings"]).iter().map(|w|json!({
                "id":id(), "code":w,"title":"Onshape reference", "message":text(w).replace('_'," "),
                "severity":"warning","importRunId":run,"snapshotId":snapshot,"createdAt":finished
            })).collect();
            if let Some(message)=failure {
                warnings.push(json!({
                    "id":id(),"severity":"error","code":"sync_failed","message":message,
                    "title":"Import failed","importRunId":run,"createdAt":finished
                }))
            }
            let result=json!({
                "importRunId":run,"syncJobId":job,"snapshotId":snapshot,"status":status,"callsUsed":calls,
                "assemblyNodeCount":count("nodes"),"partDefinitionCount":count("parts"),"partInstanceCount":count("instances"),
                "warningCount":warnings.len(),"unchanged":unchanged,"checkedAt":saved.map(|s|&s["item"]["checkedAt"]),
                "stoppedReason":failure,"syncLevel":level,"linkOnly":level=="link_only"
            });
            let item=json!({
                "id":run,"onshapeDocumentRefId":reference["id"],"status":status,"syncLevel":level,
                "requestedBy":actor,"callsUsed":calls,"callsEstimated":estimate["callsEstimated"],
                "startedAt":started,"createdAt":started,"completedAt":finished,
                "errorMessage":failure,"stoppedReason":failure,"rawSummaryJson":result
            });
            let job_record=json!({
                "id":job,"importRunId":run,"onshapeDocumentRefId":reference["id"],"actor":actor,
                "sourceReferenceJson":webhook::public_reference(&reference),"status":status,"startedAt":started,"createdAt":started,
                "completedAt":finished,"errorMessage":failure,"summaryJson":result
            });
            audit(d,&user,"create","cad_import",&item);
            rows(d,"onshapeRuns").insert(0,json!({"id":run,"item":item,"job":job_record,"logs":logs,"warnings":warnings}));
            Ok(result)
        })
    }).await?;
    Ok((code, Json(json!({"result":result}))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_blocks_survive_restart_but_allow_cached_and_link_only_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.redb");
        let reference = json!({"id":"robot", "elementId":"top", "referenceType":"workspace"});
        let store = Store::open(&path, None).unwrap();
        store.mutate(|d| {
            rows(d,"onshapeSnapshots").push(json!({"id":"saved","item":{"onshapeDocumentRefId":"robot"},"expires":Utc::now().timestamp()+300,"bom":true}));
            record_stop(d,429,Some("120"));
            Ok(Value::Null)
        }).unwrap();
        drop(store);
        let store = Store::open(&path, None).unwrap();
        let ws = store.read().unwrap();
        let usage = budget(&ws.data);
        let until = chrono::DateTime::parse_from_rfc3339(text(&usage["retryAfterUntil"])).unwrap();
        assert!(until > Utc::now() + chrono::TimeDelta::seconds(90));
        let estimate = plan(&ws.data, &reference, "shallow", None)
            .unwrap()
            .estimate;
        assert_eq!(estimate["budgetAllowsSync"], false);
        assert!(array(&estimate["warnings"]).contains(&json!("provider_rate_limited")));
        assert!(store.mutate(charge_attempt).is_err());
        drop(ws);
        store
            .mutate(|d| {
                rows(d, "onshapeBudget")[0]["retryAfterUntil"] = json!("2020-01-01T00:00:00Z");
                assert!(budget(d)["retryAfterUntil"].is_null());
                record_stop(d, 402, None);
                Ok(Value::Null)
            })
            .unwrap();
        drop(store);
        let store = Store::open(&path, None).unwrap();
        let ws = store.read().unwrap();
        let estimate = plan(&ws.data, &reference, "deep_release", None)
            .unwrap()
            .estimate;
        assert!(array(&estimate["warnings"]).contains(&json!("provider_quota_exhausted")));
        assert!(plan(&ws.data, &reference, "deep_release", Some(&json!({}))).is_err());
        for level in ["bom", "link_only"] {
            let allowed = plan(&ws.data, &reference, level, Some(&json!({"maxCalls":0}))).unwrap();
            assert_eq!(allowed.estimate["budgetAllowsSync"], true);
        }
    }

    #[test]
    fn same_bom_renews_only_assembly_freshness_and_changed_quantity_requires_a_snapshot() {
        let reference = json!({"id":"robot","elementId":"top","referenceType":"workspace"});
        let digest = |amount, reverse| {
            let mut items = vec![
                json!({"id":"a","partId":"plate","quantity":amount}),
                json!({"id":"b","partId":"guard"}),
            ];
            if reverse {
                items.reverse();
            }
            let mut graph = Graph::default();
            graph
                .add(
                    &reference,
                    &json!({"id":"root","instances":items}),
                    None,
                    "",
                    0,
                )
                .unwrap();
            graph.fingerprint().unwrap()
        };
        let store = Store::tutorial().unwrap();
        store.mutate(|d| {
            rows(d,"onshapeSnapshots").push(json!({"id":"saved","item":{"onshapeDocumentRefId":"robot","createdAt":"original"},
                "fingerprint":digest(1,false),"expires":0,"bom":true,"metadata":true,"metadataExpires":0}));
            assert!(refresh_unchanged(d,&reference,&digest(2,false),"changed").is_none());
            assert_eq!(plan(d,&reference,"bom",None)?.estimate["callsEstimated"],1);
            assert_eq!(refresh_unchanged(d,&reference,&digest(1,true),"rechecked"),Some(json!("saved")));
            assert_eq!(plan(d,&reference,"bom",None)?.estimate["callsEstimated"],0);
            assert_eq!(plan(d,&reference,"shallow",None)?.estimate["callsEstimated"],1);
            assert_eq!(d["onshapeSnapshots"].len(),1);
            assert_eq!(d["onshapeSnapshots"][0]["item"]["checkedAt"],"rechecked");
            assert_eq!(d["onshapeSnapshots"][0]["item"]["createdAt"],"original");
            Ok(Value::Null)
        }).unwrap();
    }

    #[test]
    fn native_bom_retains_parent_columns_and_revision() {
        let root=normalize_root(json!({"instances":[
            {"id":"screw","parentId":"drive","partSource":{"partId":"M4","documentMicroversion":"v2"},"cells":[{"label":"Qty","value":4},{"label":"Part Name","displayValue":"Screw"}]},
            {"id":"drive","name":"Drive","type":"Assembly"}]})).unwrap();
        let mut graph = Graph::default();
        graph.add(&json!({}), &root, None, "", 0).unwrap();
        assert_eq!(graph.parts[0]["name"], "Screw");
        assert_eq!(graph.parts[0]["microversionId"], "v2");
        assert_eq!(graph.instances[0]["quantity"], 4);
        assert_eq!(
            graph.instances[0]["parentAssemblyNodeId"],
            graph.nodes[1]["id"]
        );
    }
    #[test]
    fn reference_and_graph_preserve_repeated_parts() {
        let reference = parse("https://cad.onshape.com/documents/test/v/rev/e/master").unwrap();
        assert_eq!(reference["versionId"], "rev");
        assert!(parse("https://cad.onshape.com.invalid/documents/test/v/rev").is_err());
        let mut graph = Graph::default();
        graph.add(&reference,&json!({"name":"Robot","children":[{"partId":"plate","quantity":2},{"partId":"plate"}]}),None,"",0).unwrap();
        assert_eq!(
            (graph.nodes.len(), graph.parts.len(), graph.instances.len()),
            (1, 1, 2)
        );
        assert_eq!(graph.instances[0]["quantity"], 2);
    }
}
