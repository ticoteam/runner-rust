//! A managed runner must interrupt a real child and settle a turn while
//! the hub withholds the answer to an ordinary input poll.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::{net::TcpListener, process::Command, sync::Notify, time::timeout};

const DRAFT: &[u8] = b"Draft during provider output\x00\xff\n";
struct Stamp {
    mono: Instant,
    wall_us: u128,
}

impl Stamp {
    fn now() -> Self {
        Self {
            mono: Instant::now(),
            wall_us: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_micros(),
        }
    }
}

#[derive(Default)]
struct Trace {
    claim: Option<Value>,
    thread: Value,
    events: Vec<Value>,
    held: Option<(Instant, File)>,
    release: Option<Stamp>,
    capture: Value,
    complete: Option<(Stamp, Value)>,
    updates: Vec<Value>,
}

struct Hub {
    work: PathBuf,
    send_release: Notify,
    trace: Mutex<Trace>,
}

async fn release(State(hub): State<Arc<Hub>>) -> &'static str {
    hub.send_release.notified().await;
    hub.trace.lock().unwrap().release = Some(Stamp::now());
    "event: ready\ndata: {\"seq\":1,\"release\":\"next\"}\n\n"
}

fn partial(event: &Value) -> bool {
    event["kind"] == "message"
        && event["payload"]["final"] == false
        && event["payload"]["text"] == "Unfinished report"
}

impl Hub {
    fn hold(&self) -> Result<bool> {
        let arrived = Instant::now();
        let mut trace = self.trace.lock().unwrap();
        // Earlier polls (including any from Codex) must not start the drain.
        if !trace.events.iter().any(partial) {
            return Ok(false);
        }
        ensure!(trace.held.is_none(), "unexpected second held poll");
        // The fallback can have another workspace. Keep the open descriptor
        // even if this turn's workspace disappears before settlement.
        let mut observer = None;
        for entry in fs::read_dir(&self.work)? {
            let path = entry?.path().join(".drain-interrupt");
            if path.is_file() && path.metadata()?.len() == 0 {
                ensure!(observer.replace(File::open(&path)?).is_none());
                fs::write(path.with_file_name("draft.bin"), DRAFT)?;
            }
        }
        trace.held = Some((arrived, observer.context("no active Claude observer")?));
        self.send_release.notify_one();
        Ok(true)
    }
}

async fn respond(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    if path.ends_with("/inputs") && hub.hold().unwrap() {
        // No success, error or timeout response, even during shutdown.
        return std::future::pending().await;
    }
    let mut trace = hub.trace.lock().unwrap();
    Json(match path.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":trace.claim.take()}),
        "synthetic/update" => {
            assert!(trace.complete.is_some());
            trace.updates.push(body);
            json!({"accepted":true})
        }
        _ if path.ends_with("/started") => {
            assert!(trace.thread.is_null());
            trace.thread = body["thread_id"].clone();
            json!({"started":true})
        }
        _ if path.ends_with("/thread") => {
            assert!(trace.thread.is_string());
            trace.thread = body["thread_id"].clone();
            json!({"accepted":true})
        }
        _ if path.ends_with("/renew") => json!({"lease_seconds":60}),
        _ if path.ends_with("/inputs") => json!({"messages":[]}),
        _ if path.ends_with("/events") => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], trace.events.len() + 1);
                trace.events.push(row.clone());
            }
            json!({"ack_seq":trace.events.len()})
        }
        _ if path.ends_with("/capture") => {
            assert!(trace.capture.is_null());
            trace.capture = body;
            json!({})
        }
        _ if path.ends_with("/complete") => {
            assert_eq!(body["last_seq"], trace.events.len());
            assert!(trace.complete.replace((Stamp::now(), body)).is_none());
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

fn claim(case: &str) -> Value {
    let mut row = json!({"id":case,"bot":"ops","lane":"main","lease_seconds":60,
        "conversation":{"id":"room"},"message":{"id":case,"body":"Draft a report"},
        "config":{"runtime":"claude","model":"synthetic","session":"bot",
            "synthetic_case":"drain-wait","capture_stream":"on"}});
    match case {
        "normal" => (),
        "resume" => row["message"]["body"] = json!("Finish the report"),
        "seed" => row["message"]["body"] = json!("Seed prior session"),
        "fresh" => row["fresh_session"] = json!(true),
        "stateless" => row["config"]["stateless"] = json!(true),
        "fallback" => {
            row["config"]["runtime"] = json!("codex");
            row["config"]["synthetic_case"] = json!("limit");
            row["config"]["fallback"] =
                json!({"runtime":"claude","model":"side","synthetic_case":"drain-wait"});
        }
        _ => unreachable!(),
    }
    row
}

async fn run(root: &TempDir, case: &str) -> Result<Trace> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"synthetic":true,"capacity":1,"url":url,
            "integrations":{"follow":{"drain_timeout_seconds":1}}})
        .to_string(),
    )?;
    let hub = Arc::new(Hub {
        work: root.path().join("runner-state/work"),
        send_release: Notify::new(),
        trace: Mutex::new(Trace {
            claim: Some(claim(case)),
            ..Default::default()
        }),
    });
    let app = Router::new()
        .route("/api/v2/{*path}", post(respond))
        .route("/api/v2/runners/me/events", get(release))
        .route(
            "/api/v2/runners/desired",
            get(|| async {
                Json(json!({"features":{"runner_drain":true,"planned_drain":true,
                    "attempt_thread":true,"run_session":true}}))
            }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut command = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
    command
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .kill_on_drop(true)
        .arg("--config")
        .arg(config)
        .arg("run");
    if matches!(case, "seed" | "resume") {
        command.arg("--once");
    }
    let output = timeout(Duration::from_secs(16), command.output()).await;
    server.abort();
    let trace = std::mem::take(&mut *hub.trace.lock().unwrap());
    ensure!(
        output.is_ok(),
        "{case} timed out, held={}, released={}, complete={}",
        trace.held.is_some(),
        trace.release.is_some(),
        trace.complete.is_some()
    );
    ensure!(output??.status.success(), "{case} runner failed");
    Ok(trace)
}

fn check_capture(body: &Value, fallback: bool) -> Result<()> {
    assert_eq!(body["truncated"], false);
    let frames = body["frames"]
        .as_str()
        .context("missing capture")?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut providers = Vec::new();
    let mut exchange = Vec::new();
    for row in &frames {
        if row["dir"] == "start" {
            providers.push(row["provider"].as_str().unwrap());
        } else if providers.last() == Some(&"claude") {
            let frame = &row["frame"];
            if frame["type"] == "system" {
                assert_eq!(frame["subtype"], "init");
            }
            exchange.push((
                row["dir"].as_str().unwrap(),
                frame["type"].as_str().unwrap(),
            ));
        }
    }
    if fallback {
        assert_eq!(providers, ["codex", "claude"]);
    } else {
        assert_eq!(providers, ["claude"]);
    }
    assert_eq!(
        exchange,
        [
            ("out", "user"),
            ("in", "user"),
            ("in", "system"),
            ("in", "assistant"),
            ("out", "control_request"),
            ("in", "control_response"),
        ]
    );
    Ok(())
}

fn bindings(root: &TempDir) -> Result<Vec<(String, bool, bool)>> {
    let db = Connection::open_with_flags(
        root.path().join("runner-state/continuity.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut query = db.prepare(
        "SELECT thread, side, interrupted, owner IS NULL AND proposal IS NULL FROM bindings",
    )?;
    let rows = query.query_map([], |row| {
        assert!(row.get::<_, bool>(3)?);
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

impl Trace {
    fn check(self, case: &str) -> Result<Value> {
        let (poll, mut file) = self.held.context("no pending inputs")?;
        let release = self.release.context("missing release hint")?;
        let (end, body) = self.complete.context("missing completion")?;
        assert_eq!(self.updates, [json!({"release":"next"})]);
        assert!(self.thread.is_string());
        assert_eq!(self.events.iter().filter(|e| partial(e)).count(), 1);
        check_capture(&self.capture, case == "fallback")?;
        assert_eq!(body["outcome"], "interrupted");
        let yielded = self
            .events
            .iter()
            .any(|e| e["payload"]["yielded"].is_string());
        if case == "normal" {
            assert_eq!(body["yielded"], true);
            assert_eq!(body["text"], "");
            assert!(yielded);
            let reason = self.events.iter().any(|e| {
                e["kind"] == "status" && e["payload"]["yielded"] == "Drain deadline reached"
            });
            assert!(reason);
        } else {
            assert!(body["yielded"].is_null() && !yielded);
            assert!(body["text"].as_str().unwrap().contains("review"));
            let review = self
                .events
                .iter()
                .any(|e| e["kind"] == "diagnostic" && e["payload"]["text"] == body["text"]);
            assert!(review);
        }
        if case == "fallback" {
            assert_eq!(body["fallback"], "claude");
            assert!(body.get("primary_limited").is_none());
            assert_eq!(body["session"]["why"], "fallback_side");
        }
        if case == "fresh" {
            assert_eq!(body["session"]["why"], "fresh");
        }
        let mut stamp = String::new();
        file.read_to_string(&mut stamp)?;
        let interrupt = stamp.trim().parse::<u128>().context("missing interrupt")?;
        let elapsed = (end.mono - release.mono).as_micros();
        let wall = end
            .wall_us
            .checked_sub(release.wall_us)
            .context("clock step")?;
        let received = interrupt
            .checked_sub(release.wall_us)
            .context("interrupt before release")?;
        let held = (end.mono - poll).as_micros();
        ensure!(elapsed.abs_diff(wall) < 50_000, "clock step during {case}");
        ensure!((950_000..3_500_000).contains(&received) && received <= wall);
        ensure!(elapsed < 5_000_000 && held < 10_000_000);
        Ok(json!({
            "case":case,"cap_ms":1000,"http_read_timeout_ms":10000,
            "input_to_release_us":(release.mono - poll).as_micros(),
            "release_to_interrupt_us":received,"release_to_complete_us":elapsed,
            "release_to_complete_wall_us":wall,"input_to_complete_us":held
        }))
    }
}

#[tokio::test]
async fn only_a_saved_primary_can_yield_while_inputs_are_unanswered() -> Result<()> {
    let mut metrics = Vec::new();
    let root = tempfile::tempdir()?;
    let normal = run(&root, "normal").await?;
    let saved = normal
        .thread
        .as_str()
        .context("missing primary")?
        .to_owned();
    metrics.push(normal.check("normal")?);
    assert_eq!(bindings(&root)?, [(saved.clone(), false, true)]);
    let resumed = run(&root, "resume").await?;
    let (_, body) = resumed.complete.context("no continuation result")?;
    assert_eq!(resumed.thread, saved);
    assert_eq!(body["outcome"], "completed");
    assert_eq!(body["session"]["kind"], "resumed");
    assert_eq!(body["text"], "Resumed report");
    assert!(resumed.held.is_none() && resumed.updates.is_empty());
    assert_eq!(bindings(&root)?, [(saved, false, false)]);
    let mut workspaces = fs::read_dir(root.path().join("runner-state/work"))?;
    let workspace = workspaces.next().context("no workspace")??.path();
    assert!(workspaces.next().is_none());
    assert_eq!(fs::read(workspace.join("draft.bin"))?, DRAFT);

    // Session identity includes the synthetic case. Use the same provider
    // settings for a successful seed and the independent fresh turn.
    let root = tempfile::tempdir()?;
    let seed = run(&root, "seed").await?;
    let (_, body) = seed.complete.context("missing seed")?;
    assert_eq!(body["outcome"], "completed");
    assert!(seed.updates.is_empty());
    let saved = seed.thread.as_str().context("missing seed id")?.to_owned();
    let original = bindings(&root)?;
    assert_eq!(original, [(saved.clone(), false, false)]);
    let fresh = run(&root, "fresh").await?;
    assert_ne!(fresh.thread, saved);
    metrics.push(fresh.check("fresh")?);
    assert_eq!(bindings(&root)?, original);

    for case in ["fallback", "stateless"] {
        let root = tempfile::tempdir()?;
        metrics.push(run(&root, case).await?.check(case)?);
        let rows = bindings(&root)?;
        if case == "stateless" {
            assert!(rows.is_empty());
        } else {
            assert!(rows.iter().all(|(_, side, _)| !side));
        }
    }
    if let Some(path) = std::env::var_os("DRAIN_METRICS") {
        fs::write(path, serde_json::to_vec_pretty(&metrics)?)?;
    }
    Ok(())
}
