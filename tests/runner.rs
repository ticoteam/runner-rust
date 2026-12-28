//! Execute the shipped development command with a real loopback HTTP server
//! and separate provider processes. All bodies and identities are synthetic.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use runner_rust::{delivery::Delivery, state::Config};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Data {
    queue: VecDeque<Value>,
    saved: BTreeMap<String, Value>,
    events: BTreeMap<String, Vec<Value>>,
    claims: Vec<(String, Value)>,
    starts: Vec<String>,
    completed: Vec<String>,
    acks: Vec<String>,
    renewals: usize,
    held_body: Option<Vec<u8>>,
    hold_settlement: Option<std::path::PathBuf>,
    pending_renewals: usize,
    refuse_first_post: bool,
    pending_posts: usize,
    finish_workspace: Option<std::path::PathBuf>,
    stopped_capture: Option<Value>,
    codex_methods: BTreeMap<String, Vec<String>>,
    slow_input_posts: usize,
    input_timed_out: bool,
    delta_during_poll: bool,
    first_delta: Arc<tokio::sync::Notify>,
    late_renewals: usize,
    release_pending: Arc<tokio::sync::Notify>,
    retry_posts: Vec<Instant>,
    updates: usize,
    active: usize,
    peak: usize,
    legacy: bool,
    lose_claim: bool,
    fail_completion: usize,
    refused_results: Vec<(String, Value)>,
    release: bool,
    request_restart: bool,
    wait_for_copy: bool,
    check_background: bool,
    ended_background: bool,
    desired: Value,
    assignments: Option<Value>,
    template_reports: Vec<Value>,
    login_reports: Vec<Value>,
    performance: bool,
    start_bodies: Vec<Value>,
    places: Vec<Value>,
    offer_probe: bool,
    computer: bool,
    config_names: Option<Value>,
    beats: Vec<Value>,
    reject_indices: bool,
    reject_large_files: bool,
    claim_seen: Arc<tokio::sync::Notify>,
    import_unblocked: bool,
    paused: bool,
    serial: bool,
    burst: bool,
    start_keys: Vec<String>,
    thread_posts: Vec<(String, Value)>,
    faults: Vec<Value>,
    compute: bool,
    stop_compute: bool,
    refuse_end: Option<StatusCode>,
    receipt_keys: Vec<String>,
    job_receipts: Vec<Value>,
}
type Shared = Arc<Mutex<Data>>;
struct Fixture {
    root: TempDir,
    hub: Shared,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
fn bad(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error":{"code":code,"detail":code}}))).into_response()
}
fn key(headers: &HeaderMap) -> String {
    assert_eq!(headers["authorization"], "Bearer synthetic-runner");
    headers["idempotency-key"].to_str().unwrap().into()
}

// Never accept this result until the runner has renewed twice *after*
// uploading all of its output. The later claim keeps the same supervisor
// alive for several more renewal intervals after the result is accepted.
async fn held_result(
    State(shared): State<Shared>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    assert_eq!(key(&headers), "complete:lease-pending");
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let release = {
        let mut h = shared.lock().unwrap();
        assert_eq!(body["text"], "Synthetic reply");
        assert_eq!(body["outcome"], "completed");
        let rows = &h.events["lease-pending"];
        assert!(!rows.is_empty());
        assert_eq!(body["last_seq"], rows.len());
        h.pending_posts += 1;
        if let Some(previous) = &h.held_body {
            assert_eq!(previous.as_slice(), bytes.as_ref());
        } else {
            h.held_body = Some(bytes.to_vec());
            if h.refuse_first_post {
                return bad(StatusCode::SERVICE_UNAVAILABLE, "try_later");
            }
        }
        h.release_pending.clone()
    };
    timeout(Duration::from_secs(5), release.notified())
        .await
        .expect("missing post-output renewal");
    // Make synchronous local settlement take longer than two lease periods.
    // Renewal must already have stopped while the writer waits.
    let db = shared.lock().unwrap().hold_settlement.clone();
    if let Some(path) = db {
        let lock = rusqlite::Connection::open(path).unwrap();
        lock.execute_batch("BEGIN IMMEDIATE").unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1100)).await;
            lock.execute_batch("ROLLBACK").unwrap();
        });
    }
    route(
        State(shared),
        Path("attempts/lease-pending/complete".into()),
        headers,
        Json(body),
    )
    .await
}

async fn route(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if path == "attempts/stop-held/inputs" {
        let (workspace, release) = {
            let mut h = shared.lock().unwrap();
            h.slow_input_posts += 1;
            (
                h.finish_workspace.take().unwrap(),
                h.release_pending.clone(),
            )
        };
        // Let the provider finish while this request remains outstanding.
        let mut children = std::fs::read_dir(workspace).unwrap();
        let folder = children.next().unwrap().unwrap().path();
        assert!(children.next().is_none());
        std::fs::write(folder.join(".finish-synthetic-turn"), b"").unwrap();
        timeout(Duration::from_secs(6), release.notified())
            .await
            .expect("stop was not consumed");
        return Json(json!({"messages":[{"id":"followup","from_actor":"human:test","body":"Also add July."}]})).into_response();
    }
    if path == "attempts/slow-input/inputs" {
        let delta = {
            let mut h = shared.lock().unwrap();
            h.slow_input_posts += 1;
            h.first_delta.clone()
        };
        if timeout(Duration::from_secs(5), delta.notified())
            .await
            .is_err()
        {
            shared.lock().unwrap().input_timed_out = true;
        }
        return Json(json!({"messages":[]})).into_response();
    }
    if path == "attempts/lease-observer/complete" {
        assert_eq!(shared.lock().unwrap().completed, ["lease-pending"]);
        tokio::time::sleep(Duration::from_millis(1200)).await;
    }
    let mut hub = shared.lock().unwrap();
    let k = key(&headers);
    let parts: Vec<_> = path.split('/').collect();
    let reply = match parts.as_slice() {
        ["runners", "errors"] => {
            hub.faults.push(body);
            json!({})
        }
        ["runners", "heartbeat"] => {
            hub.beats.push(body.clone());
            if hub.reject_large_files && hub.beats.len() == 1 {
                return bad(StatusCode::PAYLOAD_TOO_LARGE, "too_large");
            }
            if hub.offer_probe {
                return match hub.beats.len() {
                    1 => Json(json!({"burst_lease":{"confirmed_at_ms":1,"run_seconds":90,"draining":false}})).into_response(),
                    2 | 3 => bad(StatusCode::UNPROCESSABLE_ENTITY,"body.capabilities: unknown"),
                    _ => Json(json!({"restart":true})).into_response(),
                };
            }
            if hub.reject_indices {
                let detail = match hub.beats.len() {
                    1 => {
                        "body.capacity: too high; body.worktrees.0.backed_up: extra; body.capabilities.0: unknown; body.capabilities[2]: unknown"
                    }
                    2 => "body.capacity: too high; body.worktrees.0.backed_up: extra",
                    3 => "body.capacity: too high",
                    4 => return Json(json!({"start_places":true})).into_response(),
                    _ => return Json(json!({"restart":true})).into_response(),
                };
                return bad(StatusCode::UNPROCESSABLE_ENTITY, detail);
            }
            if hub.legacy && body["readiness"]["isolated"].is_boolean() {
                return bad(StatusCode::UNPROCESSABLE_ENTITY, "isolated");
            }
            let mut reply = json!({"start_places":!hub.legacy,"performance":hub.performance});
            if hub.request_restart
                || (hub.wait_for_copy && body["worktrees"][0]["backed_up"].is_string())
            {
                reply["restart"] = json!(true);
            }
            if hub.check_background {
                if body.get("kept_sessions").is_some() {
                    assert_eq!(body["kept_sessions"], json!(["background"]));
                    assert!(!hub.ended_background);
                    reply["end_kept"] = json!(["background"]);
                    hub.ended_background = true;
                } else if hub.ended_background {
                    reply["restart"] = json!(true);
                }
            }
            if hub.burst {
                reply["burst_lease"] =
                    json!({"confirmed_at_ms":1,"run_seconds":1,"draining":false});
            }
            if hub.serial {
                reply["turns_at_once"] = json!(1);
            }
            if hub.paused {
                reply["turns_at_once"] = json!(0);
            }
            if hub.compute {
                reply["compute_jobs"] =
                    json!([{"id":"worker","assigned_at":"a1","stop":hub.stop_compute}]);
            }
            reply
        }
        ["jobs", "claim"] => {
            hub.claim_seen.notify_one();
            hub.claims.push((k.clone(), body.clone()));
            if hub.legacy && body.get("busy_lanes").is_some() {
                return bad(StatusCode::UNPROCESSABLE_ENTITY, "busy_lanes");
            }
            if hub.lose_claim {
                hub.lose_claim = false;
                return bad(StatusCode::SERVICE_UNAVAILABLE, "offline");
            }
            let available = hub.queue.front().is_some_and(|a| {
                !body["busy_lanes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|lane| {
                        lane == &format!(
                            "{}|{}",
                            a["bot"].as_str().unwrap(),
                            a["lane"].as_str().unwrap()
                        )
                    })
            });
            let mut attempt = available.then(|| hub.queue.pop_front().unwrap());
            if body["start_places"] == true
                && let Some(active) = &mut attempt
            {
                active["start_reservation_seconds"] = json!(180);
            }
            if attempt.is_some() {
                hub.active += 1;
                hub.peak = hub.peak.max(hub.active);
            }
            json!({"attempt":attempt})
        }
        ["attempts", id, "start-place"] => {
            assert!(!id.is_empty());
            hub.places.push(body.clone());
            let reserved = *id != "blocked" || hub.starts.iter().any(|s| s == "ready");
            json!({"reserved":reserved})
        }
        ["attempts", id, "started"] => {
            hub.start_keys.push(k.clone());
            hub.start_bodies.push(body.clone());
            if (*id == "wait" && k == "started:wait") || *id == "held-refused" {
                return bad(StatusCode::CONFLICT, "start_wait");
            }
            hub.starts.push(id.to_string());
            json!({"started":true})
        }
        ["attempts", id, "thread"] => {
            assert!(hub.starts.iter().any(|s| s == id));
            assert!(!hub.completed.iter().any(|s| s == id));
            hub.thread_posts.push((k, body.clone()));
            if *id == "declined" && body["source_pending"] == true {
                return bad(StatusCode::CONFLICT, "pending_refused");
            }
            if *id == "handoff" && hub.thread_posts.len() == 2 {
                return bad(StatusCode::BAD_GATEWAY, "lost_confirmation");
            }
            json!({"accepted":true})
        }
        ["attempts", id, "events"] => {
            if *id == "lost_upload" {
                return bad(StatusCode::CONFLICT, "stale_lease");
            }
            let rows = hub.events.entry(id.to_string()).or_default();
            for row in body["events"].as_array().unwrap() {
                let seq = row["seq"].as_u64().unwrap() as usize;
                if seq == rows.len() + 1 {
                    rows.push(row.clone());
                } else {
                    assert_eq!(rows[seq - 1], *row);
                }
            }
            let count = rows.len();
            if *id == "slow-input" && rows.iter().any(|r| r["kind"] == "delta") {
                hub.delta_during_poll = hub.slow_input_posts == 1 && !hub.input_timed_out;
                hub.first_delta.notify_one();
            }
            if *id == "retry" {
                hub.retry_posts.push(Instant::now());
                if hub.retry_posts.len() == 1 {
                    return bad(StatusCode::BAD_GATEWAY, "answer_lost");
                }
            }
            json!({"ack_seq":count})
        }
        ["attempts", "batch-refuse", "inputs"] => json!({"messages":[
            {"id":"m-read","from_actor":"human:first","body":"already read"},
            {"id":"m-first","from_actor":"human:first","body":"revise June"},
            {"id":"m-first","from_actor":"human:first","body":"duplicate"},
            {"id":"m-next","from_actor":"human:second","body":"add July"}
        ]}),
        ["attempts", id, "inputs"]
            if id.starts_with("pi-ack-")
                || matches!(*id, "steer" | "unread" | "carry" | "refuse") =>
        {
            json!({"messages":[{"id":"followup","body":"continue"}]})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", id, "inputs", mid, "ack"] => {
            assert_eq!(k, format!("input-ack:{id}:{mid}"));
            if *id == "batch-refuse" {
                hub.acks.push(mid.to_string());
            } else {
                assert_eq!(*mid, "followup");
                hub.acks.push(id.to_string());
            }
            json!({})
        }
        ["attempts", id @ ("initial" | "subsequent"), "capture"] => {
            assert_eq!(body["truncated"], false);
            let methods = body["frames"]
                .as_str()
                .unwrap()
                .lines()
                .filter_map(|line| {
                    let row: Value = serde_json::from_str(line).unwrap();
                    if row["dir"] != "out" {
                        return None;
                    }
                    let method = row["frame"]["method"].as_str()?;
                    matches!(
                        method,
                        "thread/start"
                            | "thread/resume"
                            | "turn/start"
                            | "thread/backgroundTerminals/list"
                    )
                    .then(|| method.to_owned())
                })
                .collect();
            assert!(hub.codex_methods.insert(id.to_string(), methods).is_none());
            json!({})
        }
        [
            "attempts",
            "stop-held" | "stop" | "capacity-count",
            "capture",
        ] => {
            assert!(hub.stopped_capture.replace(body).is_none());
            json!({})
        }
        ["attempts", "stop-active", "renew"] => {
            // This schedule tests interruption of a confirmed turn. A lease
            // renewal can precede launch on a loaded worker.
            let active = hub.events.get("stop-active").is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["kind"] == "status"
                        && row["payload"]["state"] == "active"
                        && row["payload"]["tool_events"] == true
                })
            });
            json!({"stop":active,"stop_reason":"operator requested","lease_seconds":1})
        }
        ["attempts", "stop-held", "renew"] => {
            let stop = hub.events.get("stop-held").is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["kind"] == "message" && row["payload"]["final"] == true)
            });
            if stop {
                hub.pending_renewals += 1;
                // The second renewal proves the first stop reply was processed.
                if hub.pending_renewals == 2 {
                    hub.release_pending.notify_one();
                }
            }
            json!({"lease_seconds":1.5,"stop":stop})
        }
        ["attempts", "lease-pending", "renew"] => {
            if hub.saved.contains_key("complete:lease-pending") {
                hub.late_renewals += 1;
            } else if hub.held_body.is_some() {
                hub.pending_renewals += 1;
                if hub.pending_renewals >= 2 {
                    hub.release_pending.notify_one();
                }
            }
            json!({"lease_seconds":1.0})
        }
        ["attempts", id, "renew"] => {
            hub.renewals += 1;
            if *id == "lost" {
                return bad(StatusCode::CONFLICT, "stale_lease");
            }
            json!({"stop":*id=="stop","stop_reason":"operator requested","lease_seconds":60})
        }
        [
            "attempts",
            id @ ("privacy" | "escape" | "invalid-output"),
            "complete",
        ] => {
            let notice = k == format!("complete:{id}:refused");
            if !notice {
                assert_eq!(k, format!("complete:{id}"));
            }
            hub.refused_results.push((k, body));
            if !notice {
                return bad(StatusCode::UNPROCESSABLE_ENTITY, id);
            }
            json!({"accepted":true})
        }
        ["attempts", "lost", "complete"] => {
            assert_eq!(body["outcome"], "interrupted");
            return bad(StatusCode::CONFLICT, "stale_lease");
        }
        ["attempts", id, "complete"] => {
            assert_eq!(k, format!("complete:{id}"));
            assert_eq!(
                body["last_seq"].as_u64().unwrap() as usize,
                hub.events.get(*id).map_or(0, Vec::len)
            );
            if let Some(old) = hub.saved.insert(k, body.clone()) {
                assert_eq!(old, body);
            } else {
                hub.active = hub.active.saturating_sub(1);
            }
            hub.completed.push(id.to_string());
            if hub.fail_completion > 0 {
                hub.fail_completion -= 1;
                return bad(StatusCode::BAD_GATEWAY, "response_lost");
            }
            json!({"accepted":true})
        }
        ["runner-logins", "fixture-login", "report"] => {
            assert_eq!(k, "login:fixture-login:signed_out");
            hub.login_reports.push(body);
            json!({"state":"signed_out"})
        }
        ["bots", "ops", "template", "refresh"] => {
            hub.template_reports.push(body);
            json!({})
        }
        ["synthetic", "update"] => {
            hub.updates += 1;
            json!({"accepted":true})
        }
        ["runners", "adopt"] => json!({"adopted":body["bot"]}),
        _ => return bad(StatusCode::NOT_FOUND, "missing"),
    };
    Json(reply).into_response()
}

fn attempt(id: &str, runtime: &str, case: &str) -> Value {
    json!({"id":id,"bot":"ops","lane":id,"config":{"runtime":runtime,"model":"synthetic","synthetic_case":case},
        "message":{"id":id,"from_actor":"human:test","body":"reply"},"conversation":{"id":"demo"},"lease_seconds":if case=="hang"{0.4}else{60.0}})
}

impl Fixture {
    async fn new(queue: Vec<Value>) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let hub = Arc::new(Mutex::new(Data {
            queue: queue.into(),
            desired: json!({"features":{"run_session":true,"run_timings":true}}),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .route("/api/v2/{*path}", post(route))
            .route("/api/v2/attempts/lease-pending/complete",post(held_result))
            .route("/api/v2/config",get(|State(shared):State<Shared>|async move {
                let hub = shared.lock().unwrap();
                let mut value=hub.config_names.clone().unwrap_or_else(||json!({}));
                value["computer_logins_v1"]=json!(hub.computer);
                Json(value)
            }))
            .route("/api/v2/runner-logins",get(||async {
                Json(json!({"logins":[{"id":"fixture-login","runtime":"codex","kind":"sign_out"}]}))
            }))
            .route("/api/v2/runners/importers",get(|State(shared):State<Shared>|async move{
                let observed=shared.lock().unwrap().claim_seen.clone();
                let ok=timeout(Duration::from_secs(3),observed.notified()).await.is_ok();
                shared.lock().unwrap().import_unblocked=ok;
                Json(json!({"importers":[]}))
            }))
            .route("/api/v2/runners/desired",get(|State(shared): State<Shared>, axum::extract::Query(params): axum::extract::Query<BTreeMap<String,String>>|async move{
                assert_eq!(params["kind"], if cfg!(target_os="macos") {"mac"} else {"linux"});
                Json(shared.lock().unwrap().desired.clone())
            }))
            .route("/api/v2/runners/compute/worker",get(||async{
                Json(json!({"id":"worker","assigned_at":"a1","command":"echo completed","memory_gb":1.0,"hours":1.0,"files_base64":""}))
            }).post(|State(shared):State<Shared>,headers:HeaderMap,Json(body):Json<Value>|async move{
                let mut h = shared.lock().unwrap();
                let end = body["state"] != "running";
                h.receipt_keys.push(key(&headers));
                h.job_receipts.push(body);
                if end && let Some(status) = h.refuse_end {
                    return bad(status, "refused");
                }
                Json(json!({"stop":false})).into_response()
            }))
            .route(
                "/api/v2/runners/assignments",
                get(|State(hub): State<Shared>| async move { Json(hub.lock().unwrap().assignments.clone().unwrap_or_else(||json!([{"bot":"ops","config":{"runtime":"codex"}}]))) }),
            )
            .route(
                "/api/v2/runners/eligible",
                get(|| async { Json(json!([{"bot":"ops","generation":2}])) }),
            )
            .route(
                "/api/v2/runners/me/events",
                get(|State(h): State<Shared>| async move {
                    let hub=h.lock().unwrap();
                    if hub.wait_for_copy || hub.check_background || hub.reject_indices || hub.offer_probe {
                        "event: runner\ndata: {\"kind\":\"kept_sessions\"}\n\n"
                    } else if hub.release {
                        "event: ready\ndata: {\"seq\":1,\"release\":\"next\"}\n\n"
                    } else {
                        ""
                    }
                }),
            )
            .with_state(hub.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        std::fs::write(
            root.path().join("runner.json"),
            json!({"synthetic":true,"capacity":4,"url":url}).to_string(),
        )?;
        Ok(Self { root, hub, server })
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
        cmd.env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(self.root.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .arg("--config")
            .arg(self.root.path().join("runner.json"));
        cmd
    }
    async fn run(&self, success: bool) -> Result<()> {
        let output = timeout(
            Duration::from_secs(25),
            self.command().args(["run", "--once"]).output(),
        )
        .await??;
        ensure!(
            output.status.success() == success,
            "unexpected runner status {:?} ({})",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
}

#[tokio::test]
async fn an_idle_runner_only_accepts_a_restart_with_simulated_supervision() -> Result<()> {
    for supervised in [true, false] {
        let f = Fixture::new(vec![attempt("waiting", "codex", "ok")]).await?;
        f.hub.lock().unwrap().request_restart = true;
        let path = f.root.path().join("runner.json");
        let mut config: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        config["integrations"] = json!({"follow":{"supervised":supervised}});
        std::fs::write(&path, serde_json::to_vec(&config)?)?;
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        assert!(!hub.beats.is_empty());
        assert!(hub.beats.iter().all(|body| body.get("restart").is_none()));
        if supervised {
            assert_eq!(hub.queue.len(), 1);
            assert!(hub.start_bodies.is_empty());
        } else {
            assert_eq!(hub.saved["complete:waiting"]["outcome"], "completed");
        }
        assert_eq!(hub.updates, 0);
    }
    Ok(())
}

#[tokio::test]
async fn failure_details_and_limit_resets_are_negotiated_separately() -> Result<()> {
    for (details, reset) in [(false, false), (true, false), (false, true), (true, true)] {
        let fixture = Fixture::new(vec![attempt("limit", "antigravity", "acp-limited")]).await?;
        fixture.hub.lock().unwrap().desired = json!({"features":{
            "run_failure":details,"limit_resets_at":reset}});
        let before = chrono::Utc::now().timestamp();
        fixture.run(true).await?;
        let hub = fixture.hub.lock().unwrap();
        let body = &hub.saved["complete:limit"];
        assert_eq!(body["outcome"], "failed");
        assert_eq!(body["limited"], true);
        assert!(!body.as_object().unwrap().contains_key("resets_at"));
        assert!(body.get("retryable").is_none());
        assert_eq!(body.get("failure").is_some(), details);
        if details {
            assert_eq!(
                body["failure"],
                json!({"kind":"usage_limit","code":"api_error_429",
                "capacity":false,"retryable":true})
            );
        }
        assert_eq!(body.get("limit_resets_at").is_some(), reset);
        if reset {
            let stamp =
                chrono::DateTime::parse_from_rfc3339(body["limit_resets_at"].as_str().unwrap())?;
            assert!(
                (before + 30..=chrono::Utc::now().timestamp() + 31).contains(&stamp.timestamp())
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn managed_codex_separates_standing_lines_but_leaves_editable_data_in_the_turn() -> Result<()>
{
    for release in ["release-0.170.0", "release-0.171.0"] {
        let mut turn = attempt("context", "codex", release);
        turn["learned"] = json!({"strategy":"Editable station plan"});
        // A claim cannot override the locally loaded release rules.
        turn["config"]["broken_versions"] = json!([">=0.1.0"]);
        let fixture = Fixture::new(vec![turn]).await?;
        fixture.run(true).await?;
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(
            hub.saved["complete:context"]["outcome"], "completed",
            "{release}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn four_concurrent_provider_processes_and_upload_retry() -> Result<()> {
    let fixture = Fixture::new(vec![
        attempt("retry", "codex", "ok"),
        attempt("two", "claude", "ok"),
        attempt("three", "pi", "pi-fragments"),
        attempt("four", "antigravity", "ok"),
    ])
    .await?;
    fixture.run(true).await?;
    let h = fixture.hub.lock().unwrap();
    assert_eq!(h.saved.len(), 4);
    assert!(h.retry_posts.len() >= 2);
    assert!(h.retry_posts[1] - h.retry_posts[0] >= Duration::from_secs(1));
    // The Codex child emits two consecutive text fragments before its
    // final message. The first upload loses its reply, never its sequence.
    let deltas: Vec<_> = h.events["retry"]
        .iter()
        .filter(|row| row["kind"] == "delta")
        .collect();
    // The scheduler may make the second independent write ready before
    // the reader polls. Both boundaries are valid for this child.
    let texts: Vec<_> = deltas
        .iter()
        .map(|row| row["payload"]["text"].as_str().unwrap())
        .collect();
    assert!(texts == ["Synthetic ", "reply"] || texts == ["Synthetic reply"]);
    let pi: Vec<_> = h.events["three"]
        .iter()
        .filter(|row| row["kind"] == "delta")
        .map(|row| row["payload"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(pi, ["Synthetic reply"]);
    assert_eq!(
        h.saved["complete:retry"]["last_seq"],
        h.events["retry"].len()
    );
    assert!(h.peak >= 2);
    for body in h.saved.values() {
        assert_eq!(body["outcome"], "completed");
        assert_eq!(body["text"], "Synthetic reply");
    }
    Ok(())
}

#[tokio::test]
async fn a_held_primary_never_starts_and_unavailable_fallback_matches_the_shared_fixture()
-> Result<()> {
    let Some(root) = std::env::var_os("TICO_FIXTURES") else {
        return Ok(());
    };
    let expected: Value = serde_json::from_slice(&std::fs::read(
        std::path::PathBuf::from(root).join("held_fallback_unstarted.json"),
    )?)?;
    let mut missing = attempt("held-missing", "claude", "ok");
    missing["config"] = expected["config"].clone();
    let mut none = attempt("held-none", "claude", "ok");
    none["config"]["primary_held"] = expected["config"]["primary_held"].clone();
    none["config"]["fallback"] = json!(false);
    let mut pick = attempt("held-pick", "claude", "ok");
    pick["config"]["primary_held"] = expected["config"]["primary_held"].clone();
    pick["config"]["fallback"] = json!({"harness":"codex","model":"synthetic"});
    let fixture = Fixture::new(vec![missing, none, pick]).await?;
    fixture.run(true).await?;
    let h = fixture.hub.lock().unwrap();
    assert_eq!(h.starts, ["held-pick"]);
    let actual: Vec<_> = h.events["held-missing"]
        .iter()
        .map(|event| json!({"kind":event["kind"],"payload":event["payload"]}))
        .collect();
    assert_eq!(json!(actual), expected["events"]);
    let body = &h.saved["complete:held-missing"];
    for (field, value) in expected["completion"].as_object().unwrap() {
        assert_eq!(&body[field], value, "{field}");
    }
    assert!(body.get("fallback").is_none());
    let body = &h.saved["complete:held-none"];
    assert_eq!(body["outcome"], "failed");
    assert_eq!(body["limited"], true);
    assert_eq!(body["primary_held"], true);
    assert!(body.get("fallback").is_none());
    assert_eq!(h.events["held-none"].len(), 1);
    assert_eq!(h.events["held-none"][0]["kind"], "error");
    let body = &h.saved["complete:held-pick"];
    assert_eq!(body["outcome"], "completed");
    assert_eq!(body["primary_held"], true);
    assert_eq!(body["fallback"], "codex");
    assert!(body.get("primary_limited").is_none());
    assert_eq!(h.events["held-pick"][0]["payload"]["fallback"], "codex");
    Ok(())
}

#[tokio::test]
async fn repeated_start_wait_does_not_requeue_a_held_login_for_quota() -> Result<()> {
    let mut row = attempt("held-refused", "claude", "ok");
    row["config"]["primary_held"] = json!("2099-01-01T02:40:00Z");
    row["config"]["fallback"] = json!({"harness":"codex","model":"synthetic"});
    let fixture = Fixture::new(vec![row]).await?;
    fixture.run(true).await?;
    let h = fixture.hub.lock().unwrap();
    assert_eq!(h.start_keys.len(), 5);
    assert!(h.starts.is_empty());
    assert!(
        h.start_bodies
            .windows(2)
            .all(|pair| pair[0]["thread_id"] == pair[1]["thread_id"])
    );
    let body = &h.saved["complete:held-refused"];
    assert_eq!(body["outcome"], "interrupted");
    assert_eq!(body["primary_held"], true);
    assert_eq!(body["last_seq"], 0);
    assert!(body.get("fallback").is_none() && body.get("limited").is_none());
    Ok(())
}

#[tokio::test]
async fn claude_reads_a_hub_follow_up_before_background_completion() -> Result<()> {
    let fixture = Fixture::new(vec![attempt("steer", "claude", "claude-background")]).await?;
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    assert_eq!(hub.acks, ["steer"]);
    let saved = &hub.saved["complete:steer"];
    assert_eq!(saved["outcome"], "completed");
    assert_eq!(saved["text"], "Updated.");
    assert_eq!(saved["tokens_in"], 7);
    assert_eq!(saved["tokens_out"], 3);
    let rows: Vec<_> = hub.events["steer"]
        .iter()
        .filter(|row| row["kind"] == "tool" || row["kind"] == "message")
        .map(|row| &row["payload"])
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["status"], "started");
    assert_eq!(rows[1]["status"], "completed");
    assert_eq!(rows[1]["background"], true);
    assert_eq!(rows[2]["text"], "Updated.");
    assert_eq!(rows[2]["final"], true);
    Ok(())
}

#[tokio::test]
async fn managed_completion_excludes_progress_and_obsolete_tool_preambles() -> Result<()> {
    let cases = [
        ("progress-only", ""),
        ("early-tool", ""),
        ("nested-tool", "Checking the report."),
        ("after-tool", "Synthetic reply"),
    ];
    let fixture = Fixture::new(
        cases
            .iter()
            .map(|(case, _)| attempt(case, "claude", case))
            .collect(),
    )
    .await?;
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    for (case, expected) in cases {
        let rows = &hub.events[case];
        let preamble = rows
            .iter()
            .find(|row| {
                row["kind"] == "message" && row["payload"]["text"] == "Checking the report."
            })
            .unwrap();
        assert_eq!(
            preamble["payload"]["progress"] == true,
            case == "progress-only"
        );
        assert!(
            rows.iter()
                .any(|row| row["kind"] == "tool" && row["payload"]["status"] == "started")
        );
        let result = &hub.saved[&format!("complete:{case}")];
        assert_eq!(result["outcome"], "completed", "{case}");
        assert_eq!(result["text"], expected, "{case}");
    }
    Ok(())
}

#[test]
fn upload_retry_config_defaults_and_rejects_invalid_values() -> Result<()> {
    let mut row = json!({"synthetic":true,"url":"http://127.0.0.1:4000"});
    let config: Config = serde_json::from_value(row.clone())?;
    assert_eq!(config.upload_retry_ms.get(), 1000);
    for value in [1, u32::MAX] {
        row["upload_retry_ms"] = json!(value);
        let config: Config = serde_json::from_value(row.clone())?;
        assert_eq!(config.upload_retry_ms.get(), value);
    }
    for value in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("37"),
        json!(null),
        json!(4_294_967_296_u64),
    ] {
        row["upload_retry_ms"] = value;
        assert!(serde_json::from_value::<Config>(row.clone()).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn configured_upload_retry_reaches_startup_recovery() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    config.upload_retry_ms = 1600_u32.try_into()?;
    config.save()?;
    let stream =
        Delivery::default().start(config.store()?.0, "retry", |_| std::future::pending())?;
    stream.append("status", json!({"waiting":""})).await?;
    stream.abort().await;

    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.events["retry"].len(), 1);
    assert_eq!(h.retry_posts.len(), 2);
    assert!(h.retry_posts[1] - h.retry_posts[0] >= Duration::from_millis(1600));
    Ok(())
}

#[tokio::test]
async fn codex_resume_retries_once_and_replaces_only_after_a_confirmed_start() -> Result<()> {
    for (case, resumes, why) in [
        ("resume-once", 2, Value::Null),
        ("resume-busy", 2, json!("resume_failed")),
        ("resume-absent", 1, json!("not_found")),
        ("replacement-crash", 1, json!("not_found")),
    ] {
        let mut initial = attempt("initial", "codex", case);
        initial["config"]["capture_stream"] = json!("on");
        initial["task"] =
            json!({"id":"work","title":"test","checkpoint":"checkpoint for synthetic task"});
        let mut next = initial.clone();
        next["id"] = json!("subsequent");
        next["message"] = json!({"id":"follow","from_actor":"human:test","body":"next question"});
        let f = Fixture::new(vec![initial]).await?;
        f.run(true).await?;
        f.hub.lock().unwrap().queue.push_back(next);
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        assert_eq!(h.completed, ["initial", "subsequent"], "{case}");
        let done = &h.saved["complete:subsequent"];
        let mut expected = vec!["thread/resume"; resumes];
        if why.is_string() {
            expected.push("thread/start");
        }
        expected.push("turn/start");
        assert_eq!(h.codex_methods["subsequent"], expected, "{case}");
        let old = &h.start_bodies[0]["thread_id"];
        let new = &h.start_bodies[1]["thread_id"];
        assert_eq!(old != new, why.is_string(), "{case}");
        let db = rusqlite::Connection::open(f.root.path().join("runner-state/continuity.sqlite"))?;
        let current: String =
            db.query_row("SELECT thread FROM bindings WHERE side=0", [], |row| {
                row.get(0)
            })?;
        if case == "replacement-crash" {
            assert_eq!(done["outcome"], "failed");
            assert_eq!(old, &current);
        } else {
            assert_eq!(done["outcome"], "completed", "{case} {done}");
            assert_eq!(new, &current);
            assert_eq!(done["session"]["why"], why);
            let replacement = why.is_string();
            assert_eq!(
                done["session"]["kind"],
                if replacement { "new" } else { "resumed" }
            );
            let notes = h.events["subsequent"]
                .iter()
                .filter(|r| r["kind"] == "diagnostic")
                .filter_map(|r| r["payload"]["text"].as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if case == "resume-busy" {
                assert_eq!(done["session"]["detail"], "app server busy");
                assert!(
                    notes.contains("could not be resumed") && notes.contains("app server busy")
                );
            } else {
                assert_eq!(notes.contains("not on this computer"), replacement);
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn claude_catalogue_needs_a_current_login_and_a_compatible_hub() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    let mut cfg = Config::open(&f.root.path().join("runner.json"))?;
    let answer = json!({"type":"control_response","response":{"subtype":"success",
    "request_id":"tico-models","response":{"models":[
        {"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Synthetic Opus"},
        {"value":"old","resolvedModel":"claude-haiku-4-5-20251001","displayName":"Synthetic Haiku","overflow":true}
    ]}}});
    cfg.integrations = json!({"accounts":{"claude_models":{"":{
        "probe":{"synthetic":true,"executable":"fixture-claude","version":{"success":true,"stdout":"2.1.354 (Claude Code)"},"sign_in":"ready"},
        "reply":{"lines":[answer.to_string()],"exit":0}
    }}}});
    for (enabled, legacy, signed_in) in [
        (false, false, true),
        (true, false, true),
        (true, true, true),
        (true, true, false),
    ] {
        cfg.integrations["accounts"]["signed_out"] = if signed_in {
            json!([])
        } else {
            json!(["claude"])
        };
        cfg.save()?;
        {
            let mut h = f.hub.lock().unwrap();
            h.assignments = Some(json!([{"bot":"ops","config":{"runtime":"claude"}}]));
            h.desired["features"]["readiness_listed_models"] = json!(enabled);
            h.desired["features"]["readiness_listed_legacy"] = json!(legacy);
            h.beats.clear();
        }
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        let row = &hub.beats[0]["readiness"]["runtimes"]["claude"];
        assert_eq!(row["version"], "2.1.354 (Claude Code)");
        assert!(
            row["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|slug| slug == "claude-opus-5-6")
        );
        if enabled && legacy && signed_in {
            assert_eq!(row["listed_models"][0]["slug"], "claude-opus-5-5");
            assert_eq!(row["listed_models"][1]["legacy"], true);
        } else {
            assert!(row.get("listed_models").is_none());
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_hub_names_the_assistant_for_a_managed_personal_prompt() -> Result<()> {
    let mut row = attempt("named", "codex", "named-assistant");
    row["bot"] = json!("chief");
    row["message"]["refs"] = json!({"assistant":true});
    row["conversation"] =
        json!({"id":"desk","kind":"chat","scope":"personal","owner_actor":"human:test"});
    row["_names"] = json!({"assistant_bot":"somebody-else"});
    let f = Fixture::new(vec![row]).await?;
    {
        let mut hub = f.hub.lock().unwrap();
        hub.assignments = Some(json!([{"bot":"chief","config":{"runtime":"codex"}}]));
        hub.config_names = Some(
            json!({"assistant_bot":" chief ","company_name":"Birch Works","app_name":"Workroom"}),
        );
    }
    f.run(true).await?;
    assert_eq!(
        f.hub.lock().unwrap().saved["complete:named"]["outcome"],
        "completed"
    );
    Ok(())
}

#[tokio::test]
async fn file_instruction_retry_only_acknowledges_the_accepted_half() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    let cfg = Config::open(&f.root.path().join("runner.json"))?;
    let base = cfg.store()?.0.join("jobs/workspace/repos/acme__demo");
    std::fs::create_dir_all(&base)?;
    std::fs::write(base.join("AGENTS.md"), "synthetic instructions")?;
    {
        let mut h = f.hub.lock().unwrap();
        h.assignments = Some(json!(["alpha","beta","gamma","sigma"].map(|bot|
            json!({"bot":bot,"config":{"runtime":"codex","repo":"acme/demo"},"mail_agent":bot=="sigma"})
        )));
        h.reject_large_files = true;
    }
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert!(h.beats.len() >= 3);
    let mut accepted = BTreeMap::new();
    for (i, beat) in h.beats.iter().take(3).enumerate() {
        let files = beat["agent_instructions"].as_object().unwrap();
        assert_eq!(files.len(), if i == 0 { 4 } else { 2 });
        assert_eq!(
            beat["mail_agent_instructions"]["sigma"],
            "synthetic instructions"
        );
        if i > 0 {
            for (bot, text) in files {
                assert_eq!(text, "synthetic instructions");
                assert!(accepted.insert(bot, text).is_none());
            }
        }
    }
    assert_eq!(accepted.len(), 4);
    Ok(())
}

#[tokio::test]
async fn codex_reads_the_terminal_frame_before_treating_eof_as_failure() -> Result<()> {
    let f = Fixture::new(vec![attempt("initial", "codex", "exit-after-answer")]).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    let done = &h.saved["complete:initial"];
    assert_eq!(done["outcome"], "completed");
    assert_eq!(done["text"], "Synthetic reply");
    Ok(())
}

#[tokio::test]
async fn a_kept_codex_reuses_the_process_only_for_the_same_effective_effort() -> Result<()> {
    for (first_key, next_key, after) in [
        ("reasoning_effort", "reasoning_effort", "high"),
        ("reasoning_effort", "reasoning_effort", "xhigh"),
        ("effort", "effort", "xhigh"),
        ("effort", "reasoning_effort", "high"),
    ] {
        let mut first = attempt("initial", "codex", "codex-effort");
        first["config"]["capture_stream"] = json!("on");
        first["message"]["body"] = json!("Expect high");
        let mut next = first.clone();
        next["message"]["body"] = json!(format!("Expect {after}"));
        first["config"][first_key] = json!("high");
        next["id"] = json!("subsequent");
        next["message"]["id"] = json!("second");
        next["config"][next_key] = json!(after);
        let f = Fixture::new(vec![first, next]).await?;
        let mut cfg = Config::open(&f.root.path().join("runner.json"))?;
        cfg.integrations = json!({"faults":{"synthetic":true}});
        cfg.save()?;
        f.run(true).await?;

        let hub = f.hub.lock().unwrap();
        assert_eq!(hub.completed, ["initial", "subsequent"]);
        // The child checks the raw request. Capture deliberately omits effort.
        assert_eq!(hub.saved["complete:initial"]["outcome"], "completed");
        assert!(hub.start_bodies[0]["thread_id"].is_string());
        assert_eq!(
            hub.start_bodies[0]["thread_id"],
            hub.start_bodies[1]["thread_id"]
        );
        let done = &hub.saved["complete:subsequent"];
        assert_eq!(done["outcome"], "completed");
        assert_eq!(done["timings"]["warm"], after == "high");
        let methods = &hub.codex_methods["subsequent"];
        if after == "high" {
            assert_eq!(methods.as_slice(), ["turn/start"]);
        } else {
            assert_eq!(methods.as_slice(), ["thread/resume", "turn/start"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn codex_reuses_threads_across_model_changes_but_never_resends_after_admission() -> Result<()>
{
    for (case, warm, methods) in [
        ("ok", true, vec!["turn/start"]),
        ("switched-model", false, vec!["thread/resume", "turn/start"]),
        (
            "exit-while-parked",
            false,
            vec!["thread/resume", "turn/start"],
        ),
        ("exit-after-start", true, vec![]),
        ("reaper-sequence", true, vec!["turn/start"]),
    ] {
        let mut initial = attempt("initial", "codex", case);
        initial["config"]["capture_stream"] = json!("on");
        let mut next = initial.clone();
        next["id"] = json!("subsequent");
        next["message"] = json!({"id":"follow","from_actor":"human:test","body":"second question"});
        if case == "switched-model" {
            next["config"]["model"] = json!("second-model");
        }
        if case == "reaper-sequence" {
            // The kept child exits only after reading this turn/start.
            next["message"]["body"] = json!("Exit before replying");
        }
        let f = Fixture::new(vec![initial, next]).await?;
        let mut cfg = Config::open(&f.root.path().join("runner.json"))?;
        cfg.integrations = json!({"faults":{"synthetic":true}});
        cfg.save()?;
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        assert_eq!(h.starts, ["initial", "subsequent"], "{case}");
        assert_eq!(h.completed, ["initial", "subsequent"], "{case}");
        assert_eq!(
            h.saved["complete:initial"]["outcome"], "completed",
            "{case}"
        );
        assert_eq!(
            h.codex_methods["initial"],
            ["thread/start", "turn/start"],
            "{case}"
        );
        assert_eq!(h.codex_methods["subsequent"], methods, "{case}");
        assert!(h.start_bodies[0]["thread_id"].is_string());
        assert_eq!(
            h.start_bodies[0]["thread_id"], h.start_bodies[1]["thread_id"],
            "{case}"
        );
        let done = &h.saved["complete:subsequent"];
        assert_eq!(done["timings"]["warm"], warm, "{case}");
        assert_eq!(done["session"]["kind"], "resumed", "{case}");
        if matches!(case, "exit-after-start" | "reaper-sequence") {
            if case == "reaper-sequence" {
                assert!(done["text"].as_str().unwrap().contains("exit code 7"));
            }
            assert_eq!(done["outcome"], "failed");
            assert!(
                done["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("Process exited"))
            );
        } else {
            assert_eq!(done["outcome"], "completed", "{case}");
            assert_eq!(done["text"], "Synthetic reply", "{case}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn idle_old_server_claim_replay_and_session_fencing() -> Result<()> {
    let mut list = vec![];
    for id in ["a", "b", "c", "d"] {
        let mut row = attempt(id, "codex", "ok");
        row["lane"] = json!("main");
        if id == "c" {
            row["fresh_session"] = json!(true);
        }
        if id == "d" {
            row["session_epoch"] = json!(1);
        }
        list.push(row);
    }
    let f = Fixture::new(list).await?;
    f.hub.lock().unwrap().lose_claim = true;
    f.run(true).await?;
    {
        let h = f.hub.lock().unwrap();
        assert_eq!(h.claims[0], h.claims[1]);
        assert_eq!(h.saved["complete:b"]["session"]["kind"], "resumed");
        assert_eq!(h.saved["complete:b"]["timings"]["warm"], true);
        for id in ["a", "c", "d"] {
            assert_eq!(h.saved[&format!("complete:{id}")]["session"]["kind"], "new");
        }
    }
    f.hub.lock().unwrap().legacy = true;
    f.run(true).await?;
    assert!(
        f.hub
            .lock()
            .unwrap()
            .claims
            .last()
            .unwrap()
            .1
            .get("busy_lanes")
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn stop_lease_loss_steer_and_failed_process() -> Result<()> {
    let f = Fixture::new(vec![
        attempt("stop", "codex", "hang"),
        attempt("lost", "codex", "hang"),
        attempt("steer", "codex", "steer"),
        attempt("crash", "codex", "crash"),
    ])
    .await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert!(h.renewals >= 2);
    assert_eq!(h.saved["complete:stop"]["outcome"], "interrupted");
    assert_eq!(h.saved["complete:stop"]["text"], "operator requested");
    assert!(!h.saved.contains_key("complete:lost"));
    assert_eq!(h.saved["complete:steer"]["outcome"], "completed");
    assert_eq!(h.saved["complete:crash"]["outcome"], "failed");
    assert_eq!(h.acks, ["steer"]);
    Ok(())
}

#[tokio::test]
async fn restart_replays_exact_completion_without_reexecuting() -> Result<()> {
    let f = Fixture::new(vec![attempt("recover", "pi", "ok")]).await?;
    f.hub.lock().unwrap().fail_completion = 2;
    f.run(false).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.starts, ["recover"]);
    assert_eq!(h.completed, ["recover", "recover", "recover"]);
    assert_eq!(h.saved.len(), 1);
    Ok(())
}

#[tokio::test]
async fn pi_acknowledges_only_a_consumed_input_or_an_accepted_second_prompt() -> Result<()> {
    for case in ["pi-ack-return", "pi-ack-read", "pi-ack-reject"] {
        let f = Fixture::new(vec![attempt(case, "pi", case)]).await?;
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        let result = &h.saved[&format!("complete:{case}")];
        if case == "pi-ack-reject" {
            assert!(h.acks.is_empty());
            assert_eq!(result["outcome"], "failed");
            assert_eq!(result["undelivered"], json!(["followup"]));
        } else {
            assert_eq!(h.acks, [case]);
            assert_eq!(result["outcome"], "completed");
            assert!(result.get("undelivered").is_none());
            let expected = if case == "pi-ack-return" {
                "Synthetic reply"
            } else {
                "Before settlement"
            };
            assert_eq!(result["text"], expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_steer_carries_the_remainder_of_the_batch_in_delivery_order() -> Result<()> {
    let f = Fixture::new(vec![attempt("batch-refuse", "codex", "batch-refuse")]).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.acks, ["m-read", "m-first", "m-next"]);
    let body = &h.saved["complete:batch-refuse"];
    assert_eq!(body["outcome"], "completed");
    assert_eq!(body["text"], "Synthetic reply");
    assert!(body.get("undelivered").is_none());
    assert_eq!(
        h.events["batch-refuse"]
            .iter()
            .filter(|row| row["kind"] == "status" && row["payload"]["state"] == "active")
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn codex_only_acknowledges_recorded_or_carried_inputs() -> Result<()> {
    let f = Fixture::new(
        ["unread", "carry", "refuse"]
            .into_iter()
            .map(|case| attempt(case, "codex", case))
            .collect(),
    )
    .await?;
    f.run(true).await?;
    let mut hub = f.hub.lock().unwrap();
    hub.acks.sort();
    assert_eq!(hub.acks, ["carry", "refuse"]);
    let stopped = &hub.saved["complete:unread"];
    assert_eq!(stopped["outcome"], "interrupted");
    assert_eq!(stopped["undelivered"], json!(["followup"]));
    for id in ["carry", "refuse"] {
        let body = &hub.saved[&format!("complete:{id}")];
        assert_eq!(body["outcome"], "completed");
        assert_eq!(body["text"], "Synthetic reply");
        assert!(body.get("undelivered").is_none());
        let starts = hub.events[id]
            .iter()
            .filter(|row| row["kind"] == "status" && row["payload"]["state"] == "active")
            .count();
        assert_eq!(starts, 2);
    }
    Ok(())
}

#[tokio::test]
async fn pi_compaction_finishes_on_the_kept_session() -> Result<()> {
    let mut compact = attempt("compact", "pi", "ok");
    compact["lane"] = json!("first");
    compact["message"]["body"] = json!("/compact");
    let f = Fixture::new(vec![attempt("first", "pi", "ok"), compact]).await?;
    f.run(true).await?;
    let hub = f.hub.lock().unwrap();
    let result = &hub.saved["complete:compact"];
    assert_eq!(result["session"]["kind"], "resumed");
    assert_eq!(result["timings"]["warm"], true);
    assert_eq!(result["outcome"], "completed");
    assert_eq!(result["text"], "");
    Ok(())
}

#[tokio::test]
async fn update_is_a_single_loopback_message() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    f.hub.lock().unwrap().release = true;
    let status = timeout(Duration::from_secs(10), f.command().arg("run").status()).await??;
    assert!(status.success());
    assert_eq!(f.hub.lock().unwrap().updates, 1);
    Ok(())
}

#[tokio::test]
async fn operator_commands_only_use_synthetic_state() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    for args in [
        "doctor",
        "status",
        "adopt --bot ops --json",
        "screen on",
        "screen status",
        "screen off",
        "profile add one",
        "profile login one codex",
        "profile list",
        "flight summary --since 90s --json",
    ] {
        let out = f.command().args(args.split_whitespace()).output().await?;
        assert!(out.status.success(), "command failed: {args}");
        serde_json::from_slice::<Value>(&out.stdout)?;
    }
    for args in [
        "profile add ../bad",
        "profile login other pi",
        "flight summary --since nope",
        "enroll --url invalid --code-file missing --label x --projects .",
    ] {
        assert!(
            !f.command()
                .args(args.split_whitespace())
                .output()
                .await?
                .status
                .success()
        );
    }
    Ok(())
}

#[tokio::test]
async fn paused_hub_never_claims_but_runs_assigned_compute() -> Result<()> {
    let f = Fixture::new(vec![attempt("deferred", "codex", "ok")]).await?;
    {
        let mut h = f.hub.lock().unwrap();
        h.paused = true;
        h.compute = true;
    }
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert!(h.claims.is_empty());
    assert_eq!(h.job_receipts.first().unwrap()["starting"], true);
    let result = h.job_receipts.last().unwrap();
    assert_eq!(result["assigned_at"], "a1");
    assert_eq!(result["exit_code"], 0);
    assert!(result["log"].as_str().unwrap().contains("completed"));
    Ok(())
}

#[tokio::test]
async fn expired_start_reservation_gets_a_new_idempotency_key() -> Result<()> {
    let f = Fixture::new(vec![attempt("wait", "pi", "ok")]).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.start_keys, ["started:wait", "started:wait:1"]);
    assert_eq!(h.starts, ["wait"]);
    assert_eq!(h.saved["complete:wait"]["outcome"], "completed");
    Ok(())
}

#[tokio::test]
async fn stale_upload_stops_a_silent_provider_and_survives_restart() -> Result<()> {
    let f = Fixture::new(vec![attempt("lost_upload", "codex", "hang")]).await?;
    f.run(true).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.starts, ["lost_upload"]);
    assert!(h.saved.is_empty());
    assert!(
        f.root
            .path()
            .join("runner-state/delivery/lost_upload.lost")
            .is_file()
    );
    Ok(())
}

#[tokio::test]
async fn hard_kill_mid_turn_preserves_committed_prefix() -> Result<()> {
    let f = Fixture::new(vec![attempt("killed", "codex", "hang")]).await?;
    let mut runner = f.command().arg("run").spawn()?;
    timeout(Duration::from_secs(10), async {
        loop {
            if f.hub.lock().unwrap().events.contains_key("killed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    runner.kill().await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.starts, ["killed"]);
    assert_eq!(h.saved["complete:killed"]["outcome"], "interrupted");
    assert!(h.saved["complete:killed"]["last_seq"].as_u64().unwrap() >= 1);
    Ok(())
}

#[tokio::test]
async fn idle_deadline_and_quota_fallback_complete_independently() -> Result<()> {
    let mut limited = attempt("limited", "codex", "limit");
    limited["config"]["fallback"] = json!({"runtime":"claude","model":"fixture"});
    let mut timed = attempt("expired", "pi", "hang");
    timed["config"]["max_run_minutes"] = json!(0.005);
    let f = Fixture::new(vec![limited, timed]).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.saved["complete:limited"]["outcome"], "completed");
    assert_eq!(h.saved["complete:limited"]["fallback"], "claude");
    assert!(h.saved["complete:limited"].get("primary_limited").is_none());
    assert_eq!(h.saved["complete:expired"]["outcome"], "interrupted");
    Ok(())
}

#[tokio::test]
async fn waiting_for_a_place_yields_the_only_local_slot() -> Result<()> {
    let f = Fixture::new(vec![
        attempt("blocked", "codex", "ok"),
        attempt("ready", "claude", "ok"),
    ])
    .await?;
    f.hub.lock().unwrap().serial = true;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.starts, ["ready", "blocked"]);
    assert_eq!(h.saved.len(), 2);
    Ok(())
}

#[tokio::test]
async fn drain_replays_an_unanswered_claim_before_exit() -> Result<()> {
    let f = Fixture::new(vec![attempt("returned", "codex", "ok")]).await?;
    f.hub.lock().unwrap().lose_claim = true;
    let config = runner_rust::state::Config::open(&f.root.path().join("runner.json"))?;
    let stop = async {
        while f.hub.lock().unwrap().claims.is_empty() {
            tokio::task::yield_now().await;
        }
    };
    timeout(
        Duration::from_secs(5),
        runner_rust::supervisor::run(config, false, stop),
    )
    .await??;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.claims.len(), 2);
    assert_eq!(h.claims[0], h.claims[1]);
    assert!(h.starts.is_empty());
    assert_eq!(h.events["returned"][0]["payload"]["planned_drain"], true);
    assert_eq!(h.saved["complete:returned"]["yielded"], true);
    Ok(())
}

#[tokio::test]
async fn burst_cutoff_yields_only_a_resumable_primary_turn() -> Result<()> {
    let mut scratch = attempt("scratch", "codex", "hang");
    scratch["config"]["stateless"] = json!(true);
    let f = Fixture::new(vec![attempt("ongoing", "codex", "hang"), scratch]).await?;
    f.hub.lock().unwrap().burst = true;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.starts.len(), 2);
    for key in ["complete:ongoing", "complete:scratch"] {
        assert_eq!(h.saved[key]["outcome"], "interrupted");
    }
    assert_eq!(h.saved["complete:ongoing"]["yielded"], true);
    assert_eq!(h.saved["complete:ongoing"]["text"], "");
    assert!(h.saved["complete:scratch"]["yielded"].is_null());
    assert!(
        h.saved["complete:scratch"]["text"]
            .as_str()
            .unwrap()
            .contains("review")
    );
    Ok(())
}

#[tokio::test]
async fn compute_outage_then_process_kill_reuses_end_without_second_start() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    {
        let mut hub = f.hub.lock().unwrap();
        hub.paused = true;
        hub.compute = true;
        hub.refuse_end = Some(StatusCode::SERVICE_UNAVAILABLE);
    }
    let mut child = f.command().args(["run", "--once"]).spawn()?;
    timeout(Duration::from_secs(15), async {
        while f.hub.lock().unwrap().job_receipts.len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    child.kill().await?;
    f.hub.lock().unwrap().refuse_end = None;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.job_receipts.len(), 3);
    assert_eq!(h.job_receipts[0]["starting"], true);
    assert_eq!(h.job_receipts[1]["exit_code"], 0);
    assert_eq!(h.job_receipts[1], h.job_receipts[2]);
    assert_eq!(h.receipt_keys[1], h.receipt_keys[2]);
    assert_ne!(h.receipt_keys[0], h.receipt_keys[1]);
    Ok(())
}

#[tokio::test]
async fn stopped_listing_reports_once_even_if_the_end_is_permanently_refused() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    {
        let mut hub = f.hub.lock().unwrap();
        hub.paused = true;
        hub.compute = true;
        hub.stop_compute = true;
        hub.refuse_end = Some(StatusCode::GONE);
    }
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.job_receipts.len(), 1);
    assert_eq!(h.job_receipts[0]["state"], "stopped");
    assert_eq!(h.job_receipts[0]["assigned_at"], "a1");
    Ok(())
}

#[tokio::test]
async fn a_managed_pass_copies_the_unpublished_head_and_advertises_it() -> Result<()> {
    let fixture = Fixture::new(Vec::new()).await?;
    let config = Config::open(&fixture.root.path().join("runner.json"))?;
    let state = config.store()?;
    let jobs = runner_rust::jobs::Jobs::new(&state.0)?;
    let mut row = json!({"repo":"demo/managed","task_id":"draft","link_id":"draft-link",
                        "branch":"topic","files":{"text":"original"}});
    for operation in ["seed", "sync", "add"] {
        jobs.worktree(operation, &row).await?;
    }
    row["files"] = json!({"text":"unpublished edit"});
    let head = jobs.worktree("commit", &row).await?["last_commit"].clone();
    ensure!(head.is_string());
    fixture.hub.lock().unwrap().wait_for_copy = true;
    let status = timeout(
        Duration::from_secs(24),
        fixture.command().arg("run").status(),
    )
    .await??;
    ensure!(status.success());
    let reference = state
        .0
        .join("jobs/sources/demo__managed/.git/refs/heads/wip/draft-link");
    assert_eq!(
        std::fs::read_to_string(reference)?.trim(),
        head.as_str().unwrap()
    );
    let hub = fixture.hub.lock().unwrap();
    assert!(hub.beats.len() >= 2);
    assert!(hub.beats[0]["worktrees"][0]["backed_up"].is_null());
    let latest = &hub.beats.last().unwrap()["worktrees"][0];
    assert_eq!(latest["backed_up"], head);
    assert_eq!(latest["link_id"], "draft-link");
    assert!(latest.get("backup_error").is_none());
    Ok(())
}

#[tokio::test]
async fn heartbeat_retries_only_the_rejected_capabilities_and_capacity() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    config.capacity = 80;
    config.save()?;
    let jobs = runner_rust::jobs::Jobs::new(&config.store()?.0)?;
    let row = json!({"repo":"demo/session","task_id":"task","link_id":"linked",
        "updated":"2026-12-28T10:00:00Z","files":{"a":"base"}});
    for op in ["seed", "sync", "add"] {
        jobs.worktree(op, &row).await?;
    }
    let mut edit = row.clone();
    edit["files"] = json!({"a":"ahead"});
    jobs.worktree("commit", &edit).await?;
    let backup = jobs.worktree("backup", &row).await?["backup_head"].clone();
    assert!(backup.as_str().is_some_and(|sha| !sha.is_empty()));
    f.hub.lock().unwrap().reject_indices = true;
    let status = timeout(Duration::from_secs(20), f.command().arg("run").status()).await??;
    assert!(status.success());
    let h = f.hub.lock().unwrap();
    let [first, second, third, fourth, fresh] = h.beats.as_slice() else {
        anyhow::bail!("expected five posts, saw {}", h.beats.len())
    };
    assert_eq!(first["capacity"], 80);
    assert_eq!(first["worktrees"][0]["backed_up"], backup);
    assert_eq!(first["worktrees"][0]["record_updated"], row["updated"]);
    assert_eq!(first["worktrees"][0]["link_id"], "linked");
    let mut expected = first.clone();
    let names = expected["capabilities"].as_array_mut().unwrap();
    names.remove(2);
    names.remove(0);
    assert_eq!(second, &expected);
    expected["worktrees"][0]
        .as_object_mut()
        .unwrap()
        .remove("backed_up");
    assert_eq!(third, &expected);
    expected["capacity"] = json!(32);
    assert_eq!(fourth, &expected);
    assert_eq!(fresh["capacity"], 80);
    assert_eq!(fresh["worktrees"], third["worktrees"]);
    assert_eq!(fresh["capabilities"], third["capabilities"]);
    Ok(())
}

#[tokio::test]
async fn desired_release_drains_before_claim_even_when_stream_is_quiet() -> Result<()> {
    let f = Fixture::new(vec![attempt("pending", "codex", "ok")]).await?;
    f.hub.lock().unwrap().desired = json!({"version":"next"});
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.updates, 1);
    assert!(h.claims.is_empty());
    Ok(())
}

#[tokio::test]
async fn desired_and_heartbeat_gate_timing_and_snapshot_fields() -> Result<()> {
    for (timings, load, enabled) in [
        (false, false, false),
        (true, true, false),
        (false, true, true),
        (true, false, true),
    ] {
        let f = Fixture::new(vec![attempt("opt", "codex", "ok")]).await?;
        {
            let mut h = f.hub.lock().unwrap();
            h.desired =
                json!({"version":"dev","features":{"run_timings":timings,"load_snapshot":load}});
            h.performance = enabled;
        }
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        let result = &h.saved["complete:opt"];
        assert_eq!(result["timings"]["phases"].is_object(), timings);
        for body in [&h.start_bodies[0], result] {
            assert_eq!(body["load_snapshot"].is_object(), load && enabled);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_codex_interrupt_needs_a_terminal_frame_before_warm_reuse() -> Result<()> {
    for (scenario, warm) in [
        ("hang-first", true),
        ("late-interrupt", true),
        ("hang-until-resume", false),
    ] {
        let mut first = attempt("stop-active", "codex", scenario);
        first["lane"] = json!("main");
        first["lease_seconds"] = json!(1);
        let mut next = first.clone();
        next["id"] = json!("another");
        next["message"]["id"] = json!("another");
        next["config"]["max_run_minutes"] = json!(0.05);
        let f = Fixture::new(vec![first, next]).await?;
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        assert_eq!(h.saved["complete:stop-active"]["outcome"], "interrupted");
        let after = &h.saved["complete:another"];
        assert_eq!(after["session"]["kind"], "resumed", "{scenario}");
        assert_eq!(after["timings"]["warm"], warm, "{scenario}");
        assert_eq!(after["outcome"], "completed");
        assert_eq!(after["text"], "Synthetic reply");
    }
    Ok(())
}

#[tokio::test]
async fn a_delayed_importer_poll_does_not_block_claims() -> Result<()> {
    let f = Fixture::new(vec![attempt("work", "pi", "ok")]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    config.integrations = json!({"side_commands":{}});
    config.save()?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert!(
        h.import_unblocked,
        "side poll timed out waiting for the claim"
    );
    assert_eq!(h.saved["complete:work"]["outcome"], "completed");
    Ok(())
}

#[tokio::test]
async fn invalid_or_missing_sessions_never_start_or_upload() -> Result<()> {
    let f = Fixture::new(vec![
        attempt("missing", "codex", "close-before-thread"),
        attempt("long", "codex", "oversized-thread"),
    ])
    .await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert!(h.starts.is_empty());
    for id in ["missing", "long"] {
        let body = &h.saved[&format!("complete:{id}")];
        assert_eq!(body["outcome"], "interrupted");
        assert_eq!(body["last_seq"], 0);
        assert!(body.get("session").is_none());
        assert!(body.get("error").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn threaded_replies_and_provider_usage_survive_completion() -> Result<()> {
    let mut direct = attempt("direct", "codex", "usage");
    direct["conversation"]["parent_message_id"] = json!("room-parent");
    let mut nested = direct.clone();
    nested["id"] = json!("nested");
    nested["message"]["id"] = json!("nested");
    nested["message"]["parent_message_id"] = json!("message-parent");
    let f = Fixture::new(vec![direct, nested]).await?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    for (id, expected) in [("direct", "room-parent"), ("nested", "message-parent")] {
        let body = &h.saved[&format!("complete:{id}")];
        assert_eq!(body["parent_message_id"], expected);
        assert_eq!(body["tokens_in"], 80);
        assert_eq!(body["tokens_out"], 10);
        assert_eq!(body["outcome"], "completed");
    }
    Ok(())
}

#[tokio::test]
async fn maintenance_readiness_respects_feature_gates() -> Result<()> {
    for enabled in [false, true] {
        let f = Fixture::new(vec![]).await?;
        let mut config = Config::open(&f.root.path().join("runner.json"))?;
        config.integrations = json!({"disk":{"total_bytes":100_000_000_000u64,
            "free_bytes":5_000_000_000u64,"now":1_800_000_000,"held":[],"assigned":[]}});
        config.save()?;
        f.hub.lock().unwrap().desired = json!({"features":{
            "readiness_compute_jobs":enabled,"readiness_disk_cleanup_details":enabled
        }});
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        let beat = &h.beats[0];
        let disk = &beat["readiness"]["disk_cleanup"];
        assert_eq!(disk["still_low"], true);
        assert_eq!(disk["volumes"].is_array(), enabled);
        assert_eq!(beat.get("compute_running").is_some(), enabled);
        assert_eq!(beat["readiness"].get("compute").is_some(), enabled);
    }
    Ok(())
}

#[tokio::test]
async fn automatic_pi_compaction_restores_notes_and_invalidates_the_next_short_prompt() -> Result<()>
{
    let rows = ["one", "two", "three"]
        .into_iter()
        .map(|id| {
            let mut row = attempt(id, "pi", "restore-notes");
            row["lane"] = json!("main");
            row["config"]["max_run_minutes"] = json!(0.1);
            row["pipeline_notes"] = json!({"stage":"synthetic stage policy"});
            row
        })
        .collect();
    let f = Fixture::new(rows).await?;
    f.hub.lock().unwrap().desired = json!({"features":{"run_notes":true,"run_timings":true}});
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    for id in ["one", "two", "three"] {
        let result = &h.saved[&format!("complete:{id}")];
        assert_eq!(result["outcome"], "completed");
        assert_eq!(result["timings"]["warm"], id != "one");
        assert_eq!(result["notes"]["stage"], "given");
        assert!(result.get("session").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn pi_retains_a_small_context_despite_obsolete_rotation_limits() -> Result<()> {
    let rows = ["one", "two", "three"]
        .into_iter()
        .map(|id| {
            let mut row = attempt(id, "pi", "pi-retained");
            row["lane"] = json!("main");
            row["config"]["rotate_at"] = json!(1);
            row["config"]["rotate_after_turns"] = json!(1);
            row["pipeline_notes"] = json!({"stage":"synthetic stage policy"});
            row
        })
        .collect();
    let f = Fixture::new(rows).await?;
    f.run(true).await?;
    let hub = f.hub.lock().unwrap();
    assert_eq!(hub.start_bodies.len(), 3);
    let thread = &hub.start_bodies[0]["thread_id"];
    assert!(thread.is_string());
    for (index, id) in ["one", "two", "three"].into_iter().enumerate() {
        assert_eq!(&hub.start_bodies[index]["thread_id"], thread);
        let done = &hub.saved[&format!("complete:{id}")];
        assert_eq!(done["outcome"], "completed");
        assert_eq!(done["text"], format!("Prompt {}", index + 1));
        assert_eq!(done["timings"]["warm"], index > 0);
        assert!(done.get("rotated").is_none());
        let session = if index == 0 {
            json!({"kind":"new","why":"none_saved","detail":null})
        } else {
            json!({"kind":"resumed","why":null,"detail":null})
        };
        assert_eq!(done["session"], session);
    }
    Ok(())
}

#[tokio::test]
async fn oversized_prompt_recovery_compacts_once_or_replaces_the_provider() -> Result<()> {
    for (case, kind, why) in [
        ("compact-check", "resumed", "compacted"),
        ("compact-refusal", "new", "compact_failed"),
    ] {
        let mut rows = Vec::new();
        for id in ["initial", "retry-prompt", "normal"] {
            let mut row = attempt(id, "pi", case);
            row["lane"] = json!("main");
            if id == "retry-prompt" {
                row["message"]["body"] = json!("must compact first");
                row["config"]["compact_first"] = json!(true);
            }
            rows.push(row);
        }
        let f = Fixture::new(rows).await?;
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        let result = &h.saved["complete:retry-prompt"];
        assert_eq!(result["session"]["kind"], kind);
        assert_eq!(result["session"]["why"], why);
        assert_eq!(result["text"], "Synthetic reply");
        assert_eq!(result["timings"]["warm"], case == "compact-check");
        assert_eq!(
            h.events["retry-prompt"]
                .iter()
                .filter(|event| event["kind"] == "diagnostic"
                    && event["payload"]["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("Compacting the saved session")))
                .count(),
            1
        );
        if case == "compact-check" {
            // Only the maintenance reply carries a model request in this fixture.
            assert_eq!(result["timings"]["model_calls"], 1);
            assert_eq!(result["session"].get("detail"), Some(&Value::Null));
            let original = &h.start_bodies[0]["thread_id"];
            assert!(original.is_string());
            assert!(
                h.start_bodies
                    .iter()
                    .all(|body| &body["thread_id"] == original)
            );
        }
        assert_eq!(h.saved["complete:normal"]["session"]["kind"], "resumed");
        assert_eq!(h.saved["complete:normal"]["outcome"], "completed");
        assert_eq!(h.starts.len(), 3);
        assert!(
            !h.events["retry-prompt"]
                .iter()
                .any(|event| event.to_string().contains("Synthetic summary"))
        );
    }
    Ok(())
}

#[tokio::test]
async fn heartbeat_reports_background_work_and_confirms_end_on_the_next_exchange() -> Result<()> {
    let f = Fixture::new(vec![attempt("background", "codex", "background")]).await?;
    f.hub.lock().unwrap().check_background = true;
    let status = timeout(Duration::from_secs(12), f.command().arg("run").status()).await??;
    assert!(status.success());
    let h = f.hub.lock().unwrap();
    assert!(h.ended_background);
    assert_eq!(h.completed, ["background"]);
    let n = h.beats.len();
    assert_eq!(h.beats[n - 2]["kept_sessions"], json!(["background"]));
    assert!(h.beats[n - 1].get("kept_sessions").is_none());
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn independent_pi_rpc_receives_real_arguments_and_reuses_its_isolated_child() -> Result<()> {
    let mut second = attempt("again", "pi", "ok");
    second["lane"] = json!("first");
    let f = Fixture::new(vec![attempt("first", "pi", "ok"), second]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    config.integrations = json!({"python_pi_fixture":true});
    config.save()?;
    f.run(true).await?;
    let hub = f.hub.lock().unwrap();
    for key in ["complete:first", "complete:again"] {
        assert_eq!(hub.saved[key]["outcome"], "completed");
        assert_eq!(hub.saved[key]["text"], "Synthetic reply");
    }
    assert_eq!(hub.saved["complete:again"]["timings"]["warm"], true);
    for home in config.store()?.0.join("work").read_dir()? {
        for file in home?.path().read_dir()? {
            assert!(
                !file?
                    .file_name()
                    .to_string_lossy()
                    .starts_with("fixture-pi-")
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn supervisor_bootstraps_the_checkout_and_publishes_a_template_after_the_turn() -> Result<()>
{
    let f = Fixture::new(vec![]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    let source = config.store()?.0.join("jobs/sources/acme__demo/AGENTS.md");
    for (id, release, contents) in [
        ("bootstrap", "1.0.0", "Original"),
        ("upgrade", "2.0.0", "Revised"),
    ] {
        config.integrations = json!({"catalog":{"runner_id":"fixture","release":release,
            "templates":{"starter":{"files":{"AGENTS.md":contents}}}}});
        config.save()?;
        let mut claim = attempt(id, "codex", "checkout");
        claim["lane"] = json!("main");
        claim["config"]["repo"] = json!("acme/demo");
        claim["config"]["template"] = json!("starter");
        claim["config"]["materialize"] = json!(true);
        {
            let mut h = f.hub.lock().unwrap();
            h.assignments = Some(json!([{"bot":"ops","runner_id":"fixture","generation":1,
                "repository_present":false,"config":claim["config"]}]));
            h.queue.push_back(claim);
        }
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        assert_eq!(
            h.beats.last().unwrap()["readiness"]["bots"]["ops"]["repository_present"],
            true
        );
        assert_eq!(h.saved[&format!("complete:{id}")]["text"], "base");
        assert_eq!(
            std::fs::read_to_string(&source)?,
            runner_rust::services::instructions(contents, false)?
        );
    }
    let h = f.hub.lock().unwrap();
    let changes = h
        .template_reports
        .iter()
        .filter(|v| v["to_version"] == "2.0.0")
        .collect::<Vec<_>>();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["updated"], json!(["AGENTS.md"]));
    Ok(())
}

#[tokio::test]
async fn profile_queue_updates_the_first_heartbeat_and_fences_the_claim() -> Result<()> {
    let f = Fixture::new(vec![attempt("signed-out", "codex", "ok")]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    config.integrations = json!({"profile_logins":true,"synthetic_device":{"machine_id":"30313233343536373839616263646566"}});
    config.save()?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.login_reports.len(), 1);
    assert_eq!(h.login_reports[0]["state"], "signed_out");
    let first = &h.beats[0];
    assert_eq!(first["device_id"].as_str().unwrap().len(), 64);
    assert_eq!(
        first["readiness"]["runtimes"]["codex"]["authenticated"],
        "missing"
    );
    assert!(
        first["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("model_sign_out_v1"))
    );
    assert!(h.starts.is_empty());
    assert_ne!(h.saved["complete:signed-out"]["outcome"], "completed");
    assert_eq!(
        Config::open(&config.path)?.integrations["accounts"]["signed_out"],
        json!(["codex"])
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn independent_pi_recovers_its_own_state_across_restarts_and_honors_clear() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    let mut config = Config::open(&f.root.path().join("runner.json"))?;
    config.integrations = json!({"python_pi_fixture":true});
    config.save()?;
    for (id, fence, expected) in [
        ("first", 0, 1),
        ("return", 0, 2),
        ("clear", 1, 1),
        ("after", 1, 2),
    ] {
        let mut job = attempt(id, "pi", "ok");
        job["message"]["body"] = json!("fixture-history-count");
        job["lane"] = json!("shared");
        job["session_fence"] = json!(fence);
        if id == "return" {
            job["config"]["compact_first"] = json!(true);
        }
        f.hub.lock().unwrap().queue.push_back(job);
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        let result = &hub.saved[&format!("complete:{id}")];
        assert_eq!(result["outcome"], "completed");
        assert_eq!(result["text"], format!("Synthetic turn {expected}"));
        assert_eq!(result["timings"]["warm"], false);
        assert_eq!(
            result["session"]["kind"],
            if expected == 1 { "new" } else { "resumed" }
        );
        if id == "return" {
            assert_eq!(result["session"]["why"], "compacted");
        }
    }
    let hub = f.hub.lock().unwrap();
    let threads: Vec<_> = hub
        .start_bodies
        .iter()
        .map(|v| v["thread_id"].as_str().unwrap())
        .collect();
    assert_eq!(threads.len(), 4);
    assert_eq!(threads[0], threads[1]);
    assert_ne!(threads[1], threads[2]);
    assert_eq!(threads[2], threads[3]);
    Ok(())
}

#[tokio::test]
async fn renewal_spans_unaccepted_completion_and_stops_before_the_next_turn() -> Result<()> {
    let mut pending = attempt("lease-pending", "pi", "ok");
    pending["lease_seconds"] = json!(1.0);
    let mut observer = attempt("lease-observer", "pi", "ok");
    observer["lane"] = pending["lane"].clone();
    let fixture = Fixture::new(vec![pending, observer]).await?;
    fixture.hub.lock().unwrap().serial = true;
    fixture.hub.lock().unwrap().hold_settlement =
        Some(fixture.root.path().join("runner-state/continuity.sqlite"));
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    assert_eq!(hub.completed, ["lease-pending", "lease-observer"]);
    assert_eq!(hub.starts, hub.completed);
    assert_eq!(hub.saved.len(), 2);
    assert!(hub.held_body.is_some());
    assert_eq!(hub.pending_posts, 1);
    assert!(hub.pending_renewals >= 2);
    assert_eq!(hub.late_renewals, 0);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn retained_interpreter_changes_pi_thinking_before_the_next_prompt() -> Result<()> {
    let cases = [
        ("begin", "high", "high"),
        ("raise", "xhigh", "max"),
        ("same", "max", "max"),
        ("lower", "medium", "low"),
    ];
    let mut queue = vec![];
    for (id, effort, _) in cases {
        let mut row = attempt(id, "pi", "ok");
        row["lane"] = json!("session");
        row["config"]["reasoning_effort"] = json!(effort);
        row["message"]["body"] = json!("fixture-effort");
        queue.push(row);
    }
    let fixture = Fixture::new(queue).await?;
    let mut config = Config::open(&fixture.root.path().join("runner.json"))?;
    config.integrations = json!({"python_pi_fixture":true});
    config.save()?;
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    assert_eq!(hub.start_bodies.len(), cases.len());
    for (index, (id, _, expected)) in cases.into_iter().enumerate() {
        let result = &hub.saved[&format!("complete:{id}")];
        assert_eq!(result["outcome"], "completed");
        assert_eq!(result["text"], format!("Synthetic effort {expected}"));
        assert_eq!(result["timings"]["warm"], index != 0);
        assert_eq!(
            hub.start_bodies[index]["thread_id"],
            hub.start_bodies[0]["thread_id"]
        );
    }
    Ok(())
}

#[tokio::test]
async fn negotiated_source_identity_precedes_work_and_retries_without_a_second_prompt() -> Result<()>
{
    for id in ["handoff", "declined", "older"] {
        let mut row = attempt(id, "codex", "limit");
        row["job_id"] = json!("fixture-job");
        row["config"]["fallback"] =
            json!({"runtime":"claude","model":"fixture","reasoning_effort":"high"});
        let f = Fixture::new(vec![row]).await?;
        {
            let mut hub = f.hub.lock().unwrap();
            hub.desired["features"]["attempt_thread"] = json!(id != "older");
            hub.desired["features"]["source_continue"] = json!(true);
        }
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        assert_eq!(hub.completed, [id]);
        let result = &hub.saved[&format!("complete:{id}")];
        let posts = &hub.thread_posts;
        if id == "older" {
            assert!(posts.is_empty());
            assert_eq!(result["text"], "Synthetic reply");
            continue;
        }
        assert_eq!(posts[0].0, format!("source-pending:{id}:claude"));
        assert_eq!(posts[0].1["source_pending"], true);
        assert_ne!(posts[0].1["thread_id"], hub.start_bodies[0]["thread_id"]);
        if id == "declined" {
            assert_eq!(posts.len(), 1);
            assert_eq!(result["outcome"], "failed");
            assert_eq!(result["text"], "Fallback session could not be reserved");
            assert!(
                !hub.events[id]
                    .iter()
                    .any(|event| event["kind"] == "message")
            );
            continue;
        }
        assert_eq!(posts.len(), 3);
        assert_eq!(posts[1], posts[2]);
        assert_eq!(posts[1].0, "source-thread:handoff:claude");
        let saved = &posts[1].1["source_continuation"];
        assert_eq!(saved["thread_id"], posts[1].1["thread_id"]);
        assert!(saved["thread_id"].is_string());
        assert_eq!(saved["runtime"], "claude");
        assert_eq!(saved["harness"], "claude");
        assert_eq!(saved["reasoning_effort"], "high");
        assert_eq!(saved["model"], "fixture");
        assert_eq!(result["outcome"], "completed");
        assert_eq!(result["text"], "Synthetic reply");
        // Claude sends an assistant block followed by the finalized reply.
        let replies: Vec<_> = hub.events[id]
            .iter()
            .filter(|event| event["kind"] == "message")
            .map(|event| &event["payload"])
            .collect();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["final"], false);
        assert_eq!(replies[1]["final"], true);
        assert!(replies.iter().all(|row| row["text"] == "Synthetic reply"));
    }
    Ok(())
}

#[tokio::test]
async fn confirmed_primary_session_updates_only_a_negotiated_hub() -> Result<()> {
    let f = Fixture::new(vec![attempt("primary", "claude", "ok")]).await?;
    f.hub.lock().unwrap().desired["features"]["attempt_thread"] = json!(true);
    f.run(true).await?;
    let hub = f.hub.lock().unwrap();
    assert_eq!(hub.thread_posts.len(), 1);
    let (key, body) = &hub.thread_posts[0];
    assert_eq!(key, "thread:primary");
    assert_eq!(body.as_object().unwrap().len(), 1);
    assert_ne!(body["thread_id"], hub.start_bodies[0]["thread_id"]);
    assert_eq!(hub.saved["complete:primary"]["outcome"], "completed");
    Ok(())
}

#[tokio::test]
async fn worker_panic_recovers_ordered_output_and_frees_the_lane() -> Result<()> {
    let crash = attempt("crash", "codex", "worker-panic");
    let mut next = attempt("next", "codex", "ok");
    next["lane"] = crash["lane"].clone();
    let f = Fixture::new(vec![crash, next]).await?;
    let mut cfg = Config::open(&f.root.path().join("runner.json"))?;
    cfg.integrations = json!({"faults":{"synthetic":true}});
    cfg.save()?;
    f.run(true).await?;
    let h = f.hub.lock().unwrap();
    assert_eq!(h.completed, ["crash", "next"]);
    assert_eq!(h.starts, h.completed);
    let failed = &h.saved["complete:crash"];
    assert_eq!(failed["outcome"], "interrupted");
    assert_eq!(failed["text"], "Turn interrupted by a worker fault");
    assert_eq!(failed["last_seq"], 1);
    assert_eq!(h.events["crash"].len(), 1);
    assert_eq!(h.events["crash"][0]["kind"], "status");
    assert_eq!(h.saved["complete:next"]["text"], "Synthetic reply");
    assert_eq!(h.faults.len(), 1);
    let notices = h.faults[0]["panics"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["file"], "src/turn.rs");
    assert_eq!(notices[0].as_object().unwrap().len(), 2);
    assert!(!h.faults[0].to_string().contains("synthetic worker fault"));
    Ok(())
}

#[tokio::test]
async fn refused_result_stays_local_and_is_not_replayed() -> Result<()> {
    for id in ["privacy", "escape", "invalid-output"] {
        let row = attempt(id, "pi", "ok");
        let mut next = attempt("after", "pi", "ok");
        next["lane"] = row["lane"].clone();
        let f = Fixture::new(vec![row, next]).await?;
        f.hub.lock().unwrap().serial = true;
        f.run(true).await?;
        f.run(true).await?;
        let cfg = Config::open(&f.root.path().join("runner.json"))?;
        let store = cfg.store()?;
        let db = rusqlite::Connection::open(store.0.join("runner.sqlite"))?;
        let (phase, local): (String, String) = db.query_row(
            "SELECT phase,completion FROM attempts WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(phase, "historical");
        let original: Value = serde_json::from_str(&local)?;
        assert_eq!(original["text"], "Synthetic reply");
        assert_eq!(original["outcome"], "completed");
        let hub = f.hub.lock().unwrap();
        assert_eq!(hub.starts, [id, "after"]);
        assert_eq!(hub.completed, ["after"]);
        assert_eq!(hub.saved["complete:after"]["timings"]["warm"], false);
        assert_eq!(hub.refused_results[0], (format!("complete:{id}"), original));
        if id == "invalid-output" {
            assert_eq!(hub.refused_results.len(), 1);
        } else {
            assert_eq!(hub.refused_results.len(), 2);
            let (key, notice) = &hub.refused_results[1];
            assert_eq!(key, &format!("complete:{id}:refused"));
            assert_eq!(notice["outcome"], "failed");
            assert_eq!(notice["text"], "The hub refused this turn's reply");
            assert_eq!(notice.as_object().unwrap().len(), 3);
        }
    }
    Ok(())
}

#[tokio::test]
async fn unaccepted_retry_renews_and_repeats_exact_bytes_before_one_acceptance() -> Result<()> {
    let mut pending = attempt("lease-pending", "pi", "ok");
    pending["lease_seconds"] = json!(1.0);
    let fixture = Fixture::new(vec![pending]).await?;
    fixture.hub.lock().unwrap().refuse_first_post = true;
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    assert_eq!(hub.pending_posts, 2);
    assert!(hub.pending_renewals >= 2);
    assert_eq!(hub.completed, ["lease-pending"]);
    assert_eq!(hub.saved.len(), 1);
    assert_eq!(hub.starts, hub.completed);
    Ok(())
}

#[tokio::test]
async fn a_held_inputs_request_cannot_block_the_first_provider_delta() -> Result<()> {
    let fixture = Fixture::new(vec![attempt("slow-input", "codex", "slow-input")]).await?;
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    assert_eq!(hub.slow_input_posts, 1);
    assert!(hub.delta_during_poll);
    assert!(!hub.input_timed_out);
    assert_eq!(hub.saved["complete:slow-input"]["text"], "Synthetic reply");
    Ok(())
}

#[tokio::test]
async fn a_held_input_returning_after_the_reply_and_stop_is_carried_once() -> Result<()> {
    let mut row = attempt("stop-held", "codex", "buffered-finish");
    row["lease_seconds"] = json!(1.5);
    row["config"]["capture_stream"] = json!("on");
    let fixture = Fixture::new(vec![row]).await?;
    let state = fixture.root.path().join("runner-state");
    fixture.hub.lock().unwrap().finish_workspace = Some(state.join("work"));
    fixture.run(true).await?;
    let hub = fixture.hub.lock().unwrap();
    assert_eq!(hub.slow_input_posts, 1);
    assert!(hub.pending_renewals >= 2);
    assert!(hub.acks.is_empty());
    let body = &hub.saved["complete:stop-held"];
    assert_eq!(body["text"], "Synthetic reply");
    assert_eq!(body["outcome"], "interrupted");
    assert_eq!(body["undelivered"], json!(["followup"]));
    let capture = hub.stopped_capture.as_ref().unwrap();
    assert_eq!(capture["truncated"], false);
    let frames: Vec<_> = capture["frames"]
        .as_str()
        .unwrap()
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<_, _>>()?;
    let calls: Vec<_> = frames
        .iter()
        .filter(|row| row["dir"] == "out")
        .filter_map(|row| row["frame"]["method"].as_str())
        .filter(|method| method.starts_with("turn/"))
        .collect();
    assert_eq!(calls, ["turn/start"]);
    let db = rusqlite::Connection::open_with_flags(
        state.join("runner.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let (phase, stored): (String, String) = db.query_row(
        "SELECT inputs.phase, attempts.completion FROM inputs JOIN attempts ON attempts.id=inputs.attempt_id WHERE attempts.id='stop-held' AND inputs.message_id='followup'",
        [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    assert_eq!(phase, "carried");
    assert_eq!(serde_json::from_str::<Value>(&stored)?, *body);
    Ok(())
}

async fn busy_fixture(case: &str, supported: bool) -> Result<Fixture> {
    let mut row = attempt("busy", "codex", case);
    row["job_id"] = json!("busy-job");
    row["session_epoch"] = json!(0);
    row["config"]["fallback"] = json!({"runtime":"claude","model":"synthetic"});
    let fixture = Fixture::new(vec![row]).await?;
    fixture.hub.lock().unwrap().desired["features"]["capacity_continue"] = json!(supported);
    let mut cfg = Config::open(&fixture.root.path().join("runner.json"))?;
    cfg.integrations = json!({"fast_capacity_fixture":true});
    cfg.save()?;
    fixture.run(true).await?;
    Ok(fixture)
}

#[tokio::test]
async fn capacity_after_action_retries_without_input_then_requires_the_original_thread()
-> Result<()> {
    for (case, mode) in [
        ("busy-after", "resume"),
        ("busy-missing", "missing"),
        ("busy-after", "clear"),
        ("busy-after", "other"),
    ] {
        let f = busy_fixture(case, true).await?;
        let requested = {
            let mut h = f.hub.lock().unwrap();
            let rows = &h.events["busy"];
            assert_eq!(rows.iter().filter(|e| e["kind"] == "tool").count(), 1);
            assert_eq!(
                rows.iter()
                    .filter(|e| e["kind"] == "error"
                        && e["payload"]["error"]
                            .as_str()
                            .unwrap_or_default()
                            .starts_with("Model overloaded, retrying"))
                    .count(),
                5
            );
            let first = &h.saved["complete:busy"];
            assert_eq!(first["outcome"], "failed");
            assert_eq!(first["continues"], true);
            assert!(first.get("limited").is_none() && first.get("fallback").is_none());
            let mut next = attempt("continue", "codex", case);
            next["lane"] = json!("busy");
            next["job_id"] = json!("busy-job");
            next["session_epoch"] = json!(if mode == "clear" { 1 } else { 0 });
            let thread = if mode == "other" {
                json!("different")
            } else {
                h.start_bodies[0]["thread_id"].clone()
            };
            next["continue_thread"] = thread.clone();
            h.queue.push_back(next);
            thread
        };
        f.run(true).await?;
        let h = f.hub.lock().unwrap();
        assert_eq!(h.starts, ["busy", "continue"]);
        assert_eq!(h.start_bodies[1]["thread_id"], requested);
        let result = &h.saved["complete:continue"];
        assert!(result.get("continues").is_none());
        if mode == "resume" {
            assert_eq!(result["outcome"], "completed");
            assert_eq!(result["text"], "Synthetic reply");
        } else {
            assert_eq!(result["outcome"], "interrupted");
            assert!(h.events.get("continue").is_none_or(|rows| rows.is_empty()));
        }
    }
    Ok(())
}

#[tokio::test]
async fn overload_can_clear_fall_back_or_end_without_server_support() -> Result<()> {
    for (case, outcome) in [
        ("busy-once", "completed"),
        ("busy-before", "completed"),
        ("busy-after", "failed"),
    ] {
        let f = busy_fixture(case, false).await?;
        let h = f.hub.lock().unwrap();
        let result = &h.saved["complete:busy"];
        assert_eq!(result["outcome"], outcome);
        assert!(result.get("continues").is_none());
        assert_eq!(result.get("fallback").is_some(), case == "busy-before");
        if case == "busy-once" {
            assert_eq!(result["text"], "Synthetic reply");
            assert_eq!(
                h.events["busy"]
                    .iter()
                    .filter(|e| e["kind"] == "error")
                    .count(),
                1
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn stop_cancels_an_overload_wait_before_a_new_start() -> Result<()> {
    let mut pending = attempt("stop", "codex", "busy-after");
    pending["lease_seconds"] = json!(1.5);
    pending["config"]["capture_stream"] = json!("on");
    let f = Fixture::new(vec![pending]).await?;
    f.run(true).await?;
    let hub = f.hub.lock().unwrap();
    let result = &hub.saved["complete:stop"];
    assert_eq!(turn_inputs(&hub)?, [1]);
    assert_eq!(result["outcome"], "interrupted");
    assert_eq!(result["text"], "operator requested");
    assert!(result.get("continues").is_none());
    assert_eq!(
        hub.events["stop"]
            .iter()
            .filter(|r| r["kind"] == "error")
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn heartbeat_offers_follow_managed_features_in_wire_order() -> Result<()> {
    for logins in [false, true] {
        let f = Fixture::new(vec![]).await?;
        let mut config = Config::open(&f.root.path().join("runner.json"))?;
        config.integrations = json!({"profile_logins":logins});
        config.save()?;
        f.hub.lock().unwrap().offer_probe = true;
        let status = timeout(Duration::from_secs(20), f.command().arg("run").status()).await??;
        assert!(status.success());
        let hub = f.hub.lock().unwrap();
        let [first, managed, retry, last] = hub.beats.as_slice() else {
            anyhow::bail!("expected four heartbeats, got {}", hub.beats.len())
        };
        let mut names = vec![
            "task_lanes_v2",
            "session_roots_v1",
            "task_goals_v1",
            "capacity_continue_v1",
            "source_continue_v1",
        ];
        if logins {
            names.extend(["model_sign_out_v1", "model_remove_v1", "model_connect_v1"]);
        }
        names.extend([
            "turns_at_once_v1",
            "private_lanes_v1",
            "model_subscriptions_v1",
            "model_subscription_activation_v1",
            "threads_v1",
            "harness_allocation_v1",
            "make_page",
            "fork_session_v1",
            "fresh_session_v1",
            "plan_switch_resume_v1",
            "voice_sessions_v1",
            "push_hints_v1",
            "voice_session_resume_v1",
            "voice_inputs_v1",
            "relay_hints_v1",
            "burst_preparation_v1",
        ]);
        if cfg!(target_os = "linux") {
            names.push("compute_jobs_v1");
        }
        names.push("plan_usage_v1");
        assert_eq!(first["capabilities"], json!(names));
        names.push("burst_lease_v1");
        assert_eq!(managed["capabilities"], json!(names));
        names.pop();
        assert_eq!(retry["capabilities"], json!(names));
        // The newer extension goes before plan usage despite wire order.
        names.remove(names.len() - 2);
        assert_eq!(last["capabilities"], json!(names));
    }
    Ok(())
}

#[tokio::test]
async fn allocation_is_reported_at_the_provider_boundary() -> Result<()> {
    for runtime in ["codex", "claude", "pi", "antigravity"] {
        let f = Fixture::new(vec![attempt("wait", runtime, "ok")]).await?;
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        assert!(
            hub.beats[0]["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!("harness_allocation_v1"))
        );
        assert_eq!(hub.start_keys, ["started:wait", "started:wait:1"]);
        assert_eq!(hub.places.len(), 2, "{runtime}");
        assert_eq!(hub.places[0], json!({}));
        assert_eq!(
            hub.start_bodies[0]["thread_id"],
            hub.start_bodies[1]["thread_id"]
        );
        for request in [&hub.places[1], &hub.start_bodies[0], &hub.start_bodies[1]] {
            assert_eq!(
                request.get("harness_allocated"),
                (runtime != "claude").then_some(&Value::Bool(true)),
                "{runtime}"
            );
        }
        assert_eq!(hub.saved["complete:wait"]["outcome"], "completed");
    }
    Ok(())
}

#[tokio::test]
async fn computer_login_needs_server_and_every_live_assignment() -> Result<()> {
    for (server, mixed) in [(false, false), (true, true), (true, false)] {
        let agreed = server && !mixed;
        let mut row = attempt("computer", "codex", "ok");
        row["profile"] = json!("absent");
        row["computer_logins_v1"] = json!(agreed);
        let f = Fixture::new(vec![row]).await?;
        let mut config = Config::open(&f.root.path().join("runner.json"))?;
        let mut profile = runner_rust::state::Profile::default();
        profile.runtimes.insert("codex".into(), true);
        config.profiles.insert("own".into(), profile);
        config.default_profile = Some("own".into());
        config.save()?;
        {
            let mut hub = f.hub.lock().unwrap();
            hub.computer = server;
            hub.assignments = Some(json!([
                {"bot":"old","state":"archived"},
                {"bot":"ops","computer_logins_v1":false},
                {"bot":"ops","config":{"runtime":"codex"},"computer_logins_v1":true},
                {"bot":"other","config":{"runtime":"codex"},"computer_logins_v1":!mixed}
            ]));
        }
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        let first = &hub.beats[0];
        let offers = first["capabilities"].as_array().unwrap();
        assert_eq!(offers.contains(&json!("computer_logins_v1")), agreed);
        assert_eq!(
            first["readiness"]["computer_profile"].as_str(),
            agreed.then_some("own")
        );
        assert!(first["readiness"]["bots"].get("old").is_none());
        assert_eq!(hub.starts.len(), usize::from(agreed));
        assert_eq!(
            hub.saved["complete:computer"]["outcome"],
            if agreed { "completed" } else { "interrupted" }
        );
    }
    Ok(())
}

#[tokio::test]
async fn launch_failure_only_uses_an_explicit_fallback_even_on_the_same_login() -> Result<()> {
    for named in [false, true] {
        let mut row = attempt("failed-launch", "claude", "missing-child");
        row["pipeline_notes"] = json!({"pipeline":"Fixture pipeline policy"});
        row["config"]["fallback_models"] = json!([{"runtime":"codex","model":"office"}]);
        if named {
            row["config"]["fallback"] = json!({"harness":"claude","model":"alternative"});
        }
        let fixture = Fixture::new(vec![row]).await?;
        fixture.hub.lock().unwrap().desired["features"]["run_notes"] = json!(true);
        fixture.run(true).await?;
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.starts, ["failed-launch"]);
        let result = &hub.saved["complete:failed-launch"];
        if named {
            assert_eq!(result["notes"], json!({"pipeline":"given"}));
        } else {
            assert!(result.get("notes").is_none());
        }
        assert!(result.get("primary_limited").is_none());
        assert!(result.get("limited").is_none());
        if named {
            assert_eq!(result["outcome"], "completed");
            assert_eq!(result["fallback"], "claude");
            assert!(hub.events["failed-launch"].iter().any(|e| e["kind"]=="diagnostic"
                && e["payload"]==json!({"fallback":"claude","text":"claude unavailable; running this turn on claude"})));
        } else {
            assert_eq!(result["outcome"], "failed");
            assert!(result.get("fallback").is_none());
            assert_eq!(result["text"], "Provider process could not be started");
        }
    }
    Ok(())
}

#[tokio::test]
async fn spawn_failure_after_admission_preserves_the_grant_for_pi() -> Result<()> {
    for reserved in [true, false] {
        let mut row = attempt("missing", "claude", "missing-child");
        row["start_reserved"] = json!(reserved);
        row["config"]["fallback"] = json!({"harness":"pi","model":"synthetic"});
        let fixture = Fixture::new(vec![row]).await?;
        fixture.run(true).await?;
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.start_keys, ["started:missing"]);
        assert_eq!(hub.places.len(), usize::from(!reserved));
        assert!(hub.start_bodies[0].get("harness_allocated").is_none());
        assert_eq!(hub.completed, ["missing"]);
        let result = &hub.saved["complete:missing"];
        assert_eq!(result["outcome"], "completed");
        assert_eq!(result["fallback"], "pi");
        assert_eq!(result["text"], "Synthetic reply");
        assert!(result.get("primary_limited").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn task_and_limit_side_sessions_hold_only_the_lists_the_child_received() -> Result<()> {
    for limited in [false, true] {
        let mut queue = Vec::new();
        for id in ["First", "Second", "Third"] {
            let mut row = if limited {
                let mut turn = attempt(id, "codex", "limit");
                turn["config"]["fallback"] =
                    json!({"runtime":"pi","model":"synthetic","synthetic_case":"side-notes"});
                turn
            } else {
                let mut turn = attempt(id, "pi", "side-notes");
                turn["config"]["task_model_fallback"] = json!(true);
                turn
            };
            row["message"]["body"] = json!(format!("{id} fixture turn"));
            row["lane"] = json!("task:notes");
            row["task"] = json!({"id":"notes","title":"Synthetic"});
            row["conversation"]["kind"] = json!("task");
            row["run_header"] = json!("Fixture run header");
            row["pipeline_notes"] = json!({"pipeline":"Pipeline rule A","stage": if id=="Third" {"Stage rule C"} else {"Stage rule B"}});
            queue.push(row);
        }
        let fixture = Fixture::new(queue).await?;
        fixture.hub.lock().unwrap().desired["features"]["run_notes"] = json!(true);
        fixture.run(true).await?;
        let hub = fixture.hub.lock().unwrap();
        for (id, pipeline, stage) in [
            ("First", "given", "given"),
            ("Second", "held", "held"),
            ("Third", "held", "given"),
        ] {
            let result = &hub.saved[&format!("complete:{id}")];
            assert_eq!(result["outcome"], "completed", "{limited} {id}");
            assert_eq!(
                result["session"]["kind"],
                if id == "First" { "new" } else { "resumed" }
            );
            if limited {
                assert_eq!(result["fallback"], "pi");
            }
            assert_eq!(result["notes"], json!({"pipeline":pipeline,"stage":stage}));
        }
    }
    Ok(())
}

fn turn_inputs(hub: &Data) -> Result<Vec<usize>> {
    let trace = hub
        .stopped_capture
        .as_ref()
        .expect("missing synthetic trace");
    assert_eq!(trace["truncated"], false);
    let mut sizes = Vec::new();
    for line in trace["frames"].as_str().unwrap().lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["dir"] == "out" && row["frame"]["method"] == "turn/start" {
            sizes.push(row["frame"]["params"]["input"].as_array().unwrap().len());
        }
    }
    Ok(sizes)
}

#[tokio::test]
async fn capacity_retries_have_empty_input_and_quota_never_retries() -> Result<()> {
    for (case, retries, outcome) in [
        ("busy-twice", 2, "completed"),
        ("busy-before", 5, "failed"),
        ("limit", 0, "failed"),
    ] {
        let mut row = attempt("capacity-count", "codex", case);
        row["config"]["capture_stream"] = json!("on");
        let fixture = Fixture::new(vec![row]).await?;
        fixture.hub.lock().unwrap().desired["features"]["run_failure"] = json!(true);
        let mut config = Config::open(&fixture.root.path().join("runner.json"))?;
        config.integrations = json!({"fast_capacity_fixture":true});
        config.save()?;
        fixture.run(true).await?;
        let hub = fixture.hub.lock().unwrap();
        let mut expected = vec![0; retries + 1];
        expected[0] = 1;
        assert_eq!(turn_inputs(&hub)?, expected, "{case}");
        let notices: Vec<_> = hub.events["capacity-count"]
            .iter()
            .filter(|event| event["kind"] == "error")
            .filter_map(|event| event["payload"]["error"].as_str())
            .filter(|text| text.starts_with("Model overloaded, retrying"))
            .collect();
        assert_eq!(
            notices,
            (1..=retries)
                .map(|n| format!("Model overloaded, retrying ({n}/5)"))
                .collect::<Vec<_>>()
        );
        let result = &hub.saved["complete:capacity-count"];
        assert_eq!(result["outcome"], outcome, "{case}");
        assert_eq!(result["limited"] == true, outcome == "failed");
        // A bare serverOverloaded code has no HTTP classification. The
        // retry count above distinguishes it from a structured quota hold.
        match case {
            "limit" => assert_eq!(
                result["failure"],
                json!({"kind":"usage_limit","code":"api_error_429","retryable":null,"capacity":false})
            ),
            "busy-before" => {
                assert!(result.get("failure").is_none());
                assert_eq!(result["text"], "Selected model is at capacity.");
            }
            _ => {
                assert!(result.get("failure").is_none());
                assert_eq!(result["text"], "Synthetic reply");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn managed_claude_sets_launch_flags_from_the_selected_logins_probe() -> Result<()> {
    for (case, version) in [
        ("claude-flags-new", "2.1.354 (Claude Code)"),
        ("claude-flags-old", "2.1.37 (Claude Code)"),
    ] {
        let mut job = attempt(case, "claude", case);
        job["config"]["effort"] = json!("high");
        let f = Fixture::new(vec![job]).await?;
        let mut config = Config::open(&f.root.path().join("runner.json"))?;
        config.integrations = json!({"accounts":{"claude_models":{"":{"probe":{
            "synthetic":true,"executable":"fixture-claude","version":{"success":true,"stdout":version},"sign_in":"ready"
        }}}}});
        config.save()?;
        f.run(true).await?;
        let state = f.hub.lock().unwrap();
        assert_eq!(
            state.saved[&format!("complete:{case}")]["outcome"],
            "completed",
            "{case}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_codex_command_without_a_terminal_ends_in_its_own_attempt() -> Result<()> {
    for (case, pages, exited) in [
        ("codex-settle", 1, true),
        ("codex-settle-pages", 2, true),
        ("codex-settle-live", 1, false),
        ("codex-settle-refused", 1, false),
    ] {
        let mut first = attempt("initial", "codex", case);
        first["config"]["capture_stream"] = json!("on");
        let mut next = first.clone();
        next["id"] = json!("subsequent");
        next["message"]["id"] = json!("second");
        let f = Fixture::new(vec![first, next]).await?;
        let mut cfg = Config::open(&f.root.path().join("runner.json"))?;
        cfg.integrations = json!({"faults":{"synthetic":true}});
        cfg.save()?;
        f.run(true).await?;
        let hub = f.hub.lock().unwrap();
        assert_eq!(hub.completed, ["initial", "subsequent"], "{case}");
        assert_eq!(
            hub.saved["complete:initial"]["outcome"], "completed",
            "{case}"
        );
        let next = &hub.saved["complete:subsequent"];
        assert_eq!(next["outcome"], "completed", "{case}");
        assert_eq!(next["timings"]["warm"], true, "{case}");
        let mut expected = vec!["thread/start", "turn/start"];
        expected.extend(std::iter::repeat_n(
            "thread/backgroundTerminals/list",
            pages,
        ));
        assert_eq!(hub.codex_methods["initial"], expected, "{case}");
        assert_eq!(hub.codex_methods["subsequent"], ["turn/start"], "{case}");
        let tools = hub.events["initial"]
            .iter()
            .filter(|row| row["kind"] == "tool")
            .map(|row| &row["payload"])
            .collect::<Vec<_>>();
        assert_eq!(tools.len(), if exited { 2 } else { 1 }, "{case}");
        assert_eq!(tools[0]["status"], "started");
        if exited {
            assert_eq!(tools[1]["status"], "interrupted");
            assert_eq!(tools[1]["item_id"], "shell-item");
            assert_eq!(tools[1]["turn_id"], tools[0]["turn_id"]);
            assert_eq!(tools[1]["reads_only"], tools[0]["reads_only"]);
        }
        assert!(
            hub.events["subsequent"]
                .iter()
                .all(|row| row["kind"] != "tool"),
            "{case}"
        );
    }
    Ok(())
}
