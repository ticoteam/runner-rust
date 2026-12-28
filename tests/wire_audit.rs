//! Exercise the binary against an independent synthetic hub. Validate both
//! sides of each exchange against the public contract from the CI checkout.
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use regex::Regex;
use runner_rust::{accounts::Accounts, state::Config};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Contract {
    requests: Value,
    wire: Value,
}

fn contracts() -> Result<Vec<Contract>> {
    let Some(root) = std::env::var_os("REFERENCE") else {
        ensure!(
            std::env::var_os("CI").is_none(),
            "missing reference contracts"
        );
        return Ok(Vec::new());
    };
    let current = PathBuf::from(root).join("contracts/runner");
    [current.clone(), current.join("releases/0.6.458")]
        .into_iter()
        .map(|dir| {
            Ok(Contract {
                requests: serde_json::from_slice(&fs::read(dir.join("requests.json"))?)?,
                wire: serde_json::from_slice(&fs::read(dir.join("wire.json"))?)?,
            })
        })
        .collect()
}

// The JSON Schema vocabulary exercised by these two contract revisions.
// Report field paths only. No request body or response content in CI errors.
fn matches_type(name: &Value, value: &Value) -> bool {
    match name.as_str() {
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        Some("null") => value.is_null(),
        _ => false,
    }
}

fn check(root: &Value, rule: &Value, value: &Value) -> Result<()> {
    if let Some(reference) = rule["$ref"].as_str() {
        let ptr = reference
            .strip_prefix('#')
            .context("nonlocal schema reference")?;
        return check(
            root,
            root.pointer(ptr).context("missing definition")?,
            value,
        );
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(options) = rule[key].as_array() {
            let mut hits = 0;
            let mut errors = Vec::new();
            for option in options {
                match check(root, option, value) {
                    Ok(()) => hits += 1,
                    Err(e) => errors.push(format!("{e:#}")),
                }
            }
            ensure!(
                hits > 0 && (key == "anyOf" || hits == 1),
                "{key} failed {errors:?}"
            );
        }
    }
    if let Some(t) = rule.get("type") {
        ensure!(
            matches_type(t, value)
                || t.as_array()
                    .is_some_and(|types| types.iter().any(|s| matches_type(s, value))),
            "expected {t}"
        );
    }
    if let Some(c) = rule.get("const") {
        ensure!(c == value, "wrong constant");
    }
    if let Some(choices) = rule["enum"].as_array() {
        ensure!(
            rule["x-open-enum"] == true || choices.contains(value),
            "unknown enum value"
        );
    }
    let bounds = |number: f64, low: &str, high: &str| -> Result<()> {
        ensure!(
            rule[low].as_f64().is_none_or(|n| number >= n),
            "below {low}"
        );
        ensure!(
            rule[high].as_f64().is_none_or(|n| number <= n),
            "above {high}"
        );
        Ok(())
    };
    match value {
        Value::Number(n) => bounds(n.as_f64().context("invalid number")?, "minimum", "maximum")?,
        Value::String(s) => {
            bounds(s.chars().count() as f64, "minLength", "maxLength")?;
            if let Some(pattern) = rule["pattern"].as_str() {
                ensure!(Regex::new(pattern)?.is_match(s), "pattern mismatch");
            }
        }
        Value::Array(items) => {
            bounds(items.len() as f64, "minItems", "maxItems")?;
            for (i, item) in items.iter().enumerate() {
                if let Some(inner) = rule["prefixItems"].get(i).or_else(|| rule.get("items")) {
                    check(root, inner, item).with_context(|| format!("item {i}"))?;
                }
            }
        }
        Value::Object(map) => {
            bounds(map.len() as f64, "minProperties", "maxProperties")?;
            for key in rule["required"].as_array().into_iter().flatten() {
                let name = key.as_str().context("invalid required key")?;
                ensure!(map.contains_key(name), "missing {name}");
            }
            for (name, field) in map {
                if let Some(keys) = rule.get("propertyNames") {
                    check(root, keys, &json!(name))?;
                }
                let mut target = rule["properties"].get(name);
                if let Some(patterns) = rule["patternProperties"].as_object() {
                    for (pattern, schema) in patterns {
                        if Regex::new(pattern)?.is_match(name) {
                            target = Some(schema);
                        }
                    }
                }
                match target.unwrap_or(&rule["additionalProperties"]) {
                    Value::Bool(false) => bail!("undeclared field {name}"),
                    nested @ Value::Object(_) => {
                        check(root, nested, field).with_context(|| name.clone())?;
                    }
                    _ => (),
                }
            }
        }
        _ => (),
    }
    Ok(())
}

fn validate(schema: &Value, model: &str, body: &Value) -> Result<()> {
    let rule = schema["$defs"].get(model).context("missing wire model")?;
    check(schema, rule, body).with_context(|| model.to_owned())
}

#[test]
fn server_contract_rejects_malformed_frames() -> Result<()> {
    for contract in contracts()? {
        for (model, body) in [
            (
                "Heartbeat",
                json!({"version":"dev","platform":"linux","readiness":{
                "runtimes":{"codex":{"installed":true,"key_source":"computer"}}}}),
            ),
            ("Claim", json!({"busy_bots":vec!["busy";33]})),
            ("Claim", json!({"busy_lanes":vec!["ops|main";257]})),
            ("Started", json!({})),
            ("Started", json!({"thread_id":null})),
            (
                "EventBatch",
                json!({"events":[{"kind":"rate_limits","seq":1,"payload":{}}]}),
            ),
            (
                "EventBatch",
                json!({"events":[{"kind":"status","seq":0,"payload":{}}]}),
            ),
            ("Empty", json!({"lease_seconds":60})),
            (
                "Completion",
                json!({"last_seq":1,"outcome":"failed","error":"stopped"}),
            ),
            (
                "Completion",
                json!({"last_seq":1,"outcome":"completed","session":{"kind":"kept"}}),
            ),
            (
                "Completion",
                json!({"last_seq":1,"outcome":"completed","text":"é".repeat(200_001)}),
            ),
        ] {
            ensure!(
                validate(&contract.requests, model, &body).is_err(),
                "accepted invalid {model}"
            );
        }
        validate(
            &contract.requests,
            "Completion",
            &json!({"last_seq":1,"outcome":"completed","text":"é".repeat(200_000)}),
        )?;
    }
    Ok(())
}

fn attempt(id: &str, runtime: &str, case: &str) -> Value {
    let mut row = json!({
        "id":id, "job_id":format!("job-{id}"), "bot":"ops", "lane":"main",
        "generation":1, "lease_until":"2099-01-01T00:00:00Z",
        "lease_seconds":if case=="hang" {2} else {60}, "token":"synthetic",
        "start_reservation_seconds":60,
        "config":{"runtime":runtime, "session":"task", "model":"synthetic", "synthetic_case":case},
        "message":{"id":id, "from_actor":"human:test", "body":"reply"},
        "conversation":{"id":if matches!(id,"first"|"second") {"room"} else {id}},
        "task":null, "history":[], "principal":null, "chat_goal":null,
        "routine":null, "recovery":null, "computer_label":"test", "computer_logins_v1":false,
        "onboarding":"", "notes":[], "credential_vault":false, "gateway":false,
        "worktrees":[], "learned":null, "updates":null, "session_epoch":0, "bot_session_epoch":0
    });
    if id == "checkout" {
        // Invalid synthetic configuration fails before opening a repository.
        row["config"]["repo"] = json!(false);
    }
    row
}

struct Exchange {
    path: String,
    headers: HeaderMap,
    body: Value,
    reply: Value,
    status: StatusCode,
}

struct Server {
    legacy: bool,
    queue: VecDeque<Value>,
    log: Vec<Exchange>,
}

type Shared = Arc<Mutex<Server>>;

async fn record(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut server = shared.lock().unwrap();
    let mut status = StatusCode::OK;
    let parts = path.split('/').collect::<Vec<_>>();
    let unsupported = body["capabilities"]
        .as_array()
        .and_then(|values| values.iter().position(|value| value == "compute_jobs_v1"));
    let reply = match parts.as_slice() {
        ["runners", "heartbeat"] if server.legacy && unsupported.is_some() => {
            status = StatusCode::UNPROCESSABLE_ENTITY;
            let position = unsupported.unwrap_or_default();
            json!({"error":{"code":"validation","retryable":false,
                "detail":format!("body.capabilities.{position}: unknown")}})
        }
        ["runners", "heartbeat"]
            if server.legacy
                && (body.get("compute_running").is_some()
                    || body["readiness"].get("compute").is_some()) =>
        {
            status = StatusCode::UNPROCESSABLE_ENTITY;
            json!({"error":{"code":"validation", "retryable":false,
                "detail":"body.compute_running: unknown; body.readiness.compute: unknown"}})
        }
        ["runners", "heartbeat"] => json!({
            "server_time":"2026-01-01T00:00:00Z", "start_places":true, "turns_at_once":1,
            "runtime_credential_source":true, "subscription_accounts":true,
            "worktree_record_stamp":true, "worktree_actions":[], "performance":true
        }),
        ["jobs", "claim"] => {
            let busy = body["busy_lanes"].as_array().is_some_and(|a| !a.is_empty());
            let next = if busy { None } else { server.queue.pop_front() };
            json!({"attempt":next})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => json!({"started":true}),
        ["attempts", _, "events"] => {
            let last = body["events"].as_array().and_then(|a| a.last());
            json!({"ack_seq":last.map(|v| &v["seq"]), "historical":false})
        }
        ["attempts", id, "renew"] => {
            let mut response = json!({"lease_until":"2099-01-01T00:01:00Z","lease_seconds":60});
            if *id == "stop" {
                response["stop"] = json!(true);
                response["stop_reason"] = json!("synthetic stop");
            }
            response
        }
        ["attempts", id, "complete"] => json!({
            "attempt_id":id, "outcome":body["outcome"], "message":null
        }),
        ["attempts", _, "inputs"] => return (status, Json(json!({"messages":[]}))),
        _ => return (StatusCode::NOT_FOUND, Json(json!({}))),
    };
    server.log.push(Exchange {
        path,
        headers,
        body,
        reply: reply.clone(),
        status,
    });
    (status, Json(reply))
}

fn audit(log: &[Exchange], contract: &Contract) -> Result<()> {
    let mut starts = BTreeSet::new();
    let mut sequences = BTreeMap::new();
    let mut completed = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut ready = false;
    let mut renewed = false;
    let mut reserved = BTreeSet::new();
    for exchange in log {
        let Exchange {
            path,
            headers,
            body,
            reply,
            status,
        } = exchange;
        let key = headers
            .get("idempotency-key")
            .context("missing idempotency key")?
            .to_str()?;
        ensure!(
            !key.is_empty() && keys.insert(key),
            "reused key on a distinct operation"
        );
        ensure!(
            headers
                .get("authorization")
                .is_some_and(|h| h == "Bearer synthetic-runner"),
            "unexpected authorization"
        );
        let parts = path.split('/').collect::<Vec<_>>();
        let (endpoint, id) = match parts.as_slice() {
            ["runners", "heartbeat"] => ("heartbeat", ""),
            ["jobs", "claim"] => ("claim", ""),
            ["attempts", id, "start-place"] => ("start_place", *id),
            ["attempts", id, verb] => (*verb, *id),
            _ => bail!("unexpected path"),
        };
        let spec = &contract.wire["endpoints"][endpoint];
        ensure!(spec["method"] == "POST", "unexpected method");
        let expected = spec["path"]
            .as_str()
            .context("missing path")?
            .replace("{aid}", id);
        ensure!(
            format!("/api/v2/{path}") == expected,
            "unexpected request path"
        );
        let request = spec["request"].as_str().context("missing request")?;
        let checked = validate(&contract.requests, request, body);
        if *status == StatusCode::UNPROCESSABLE_ENTITY {
            ensure!(
                endpoint == "heartbeat" && checked.is_err(),
                "unwarranted refusal"
            );
            validate(&contract.wire, "ErrorEnvelope", reply)?;
            continue;
        }
        checked.with_context(|| path.clone())?;
        validate(
            &contract.wire,
            spec["answer"].as_str().context("missing answer")?,
            reply,
        )?;
        match endpoint {
            "heartbeat" => ready = true,
            "claim" => ensure!(
                ready && body["start_places"] == true && body["next_run"] == true,
                "missing negotiated claim fields"
            ),
            "start_place" => {
                reserved.insert(id);
            }
            "started" => {
                ensure!(
                    reserved.contains(id) && starts.insert(id),
                    "invalid start order"
                );
                ensure!(key == format!("started:{id}"), "wrong start key");
            }
            "events" => {
                let seq = sequences.entry(id).or_insert(0_u64);
                let first = *seq + 1;
                for event in body["events"].as_array().context("missing events")? {
                    *seq += 1;
                    ensure!(event["seq"] == *seq, "event gap");
                }
                ensure!(
                    key == format!("events:{id}:{first}:{seq}"),
                    "wrong event key"
                );
                ensure!(!completed.contains_key(id), "late upload");
            }
            "renew" => renewed |= id == "stop",
            "complete" => {
                ensure!(
                    starts.contains(id) == (id != "checkout"),
                    "start/completion mismatch for {id}"
                );
                ensure!(completed.insert(id, body).is_none(), "duplicate completion");
                ensure!(key == format!("complete:{id}"), "wrong completion key");
                ensure!(
                    body["last_seq"] == sequences.get(id).copied().unwrap_or(0),
                    "wrong completion cursor"
                );
            }
            _ => bail!("unexpected endpoint"),
        }
    }
    ensure!(renewed, "missing renewal");
    let usage = &completed["metered"]["usage"];
    ensure!(
        usage["input_tokens"] == 64 && usage["cached_tokens"] == 16 && usage["output_tokens"] == 10,
        "missed or duplicated metered usage"
    );
    ensure!(
        usage["segments"]
            .as_array()
            .is_some_and(|rows| rows.len() == 1),
        "missing provider segment"
    );
    for id in ["first", "second", "metered", "acp", "claude", "pi"] {
        ensure!(
            completed[id]["outcome"] == "completed" && completed[id]["text"] == "Synthetic reply",
            "missing successful reply for {id}"
        );
        ensure!(sequences[id] > 0, "empty successful stream");
    }
    ensure!(
        completed["first"]["session"]["kind"] == "new",
        "missing new session"
    );
    ensure!(
        completed["second"]["session"]["kind"] == "resumed"
            && completed["second"]["timings"]["warm"] == true,
        "missing warm resume"
    );
    ensure!(
        completed["stop"]["outcome"] == "interrupted",
        "stop ignored"
    );
    ensure!(
        completed["crash"]["outcome"] == "failed",
        "missing provider failure"
    );
    ensure!(
        completed["checkout"]["outcome"] == "interrupted" && completed["checkout"]["last_seq"] == 0,
        "invalid unstarted hand-back"
    );
    Ok(())
}

#[tokio::test]
async fn synthetic_turns_match_pinned_server_models() -> Result<()> {
    for (index, contract) in contracts()?.into_iter().enumerate() {
        let shared = Arc::new(Mutex::new(Server {
            legacy: index != 0,
            queue: VecDeque::from([
                attempt("first", "codex", "limits-then-ok"),
                attempt("second", "codex", "limits-then-ok"),
                attempt("metered", "codex", "usage"),
                attempt("acp", "antigravity", "ok"),
                attempt("claude", "claude", "ok"),
                attempt("pi", "pi", "ok"),
                attempt("stop", "codex", "hang"),
                attempt("crash", "codex", "crash"),
                attempt("checkout", "codex", "ok"),
            ]),
            log: Vec::new(),
        }));
        let app = Router::new()
            .route("/api/v2/{*path}", post(record))
            .route("/api/v2/runners/assignments", get(|| async {
                Json(json!([{"bot":"ops","config":{"runtime":"codex"}}]))
            }))
            .route("/api/v2/runners/desired", get(|| async {
                Json(json!({"features":{"load_snapshot":true,"run_session":true,"run_timings":true}}))
            }))
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let root = tempfile::tempdir()?;
        let config = root.path().join("runner.json");
        fs::write(
            &config,
            json!({
                "synthetic":true,"capacity":1,"url":url,
                "integrations":{"accounts":{"sources":{"codex":{"computer":true}}}}
            })
            .to_string(),
        )?;
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_tico-runner"));
        let child = command
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .arg("--config")
            .arg(&config)
            .args(["run", "--once"])
            .output();
        let result = tokio::time::timeout(Duration::from_secs(25), child).await;
        server.abort();
        let output = result??;
        ensure!(output.status.success(), "synthetic runner failed");
        audit(&shared.lock().unwrap().log, &contract)
            .with_context(|| format!("wire contract {index}"))?;
        let accounts = Accounts::open(&Config::open(&config)?)?;
        ensure!(
            accounts.readiness()["codex"]["five_hour"]["used_percent"] == 17,
            "provider usage sample not recorded locally"
        );
    }
    Ok(())
}
