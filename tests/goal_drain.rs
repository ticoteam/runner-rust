//! A managed update can interrupt a Codex continuation while its goal
//! lookup is still pending. The next process inherits the native goal.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{net::TcpListener, process::Command, sync::Notify, time::timeout};

#[derive(Default)]
struct Trace {
    claim: Option<Value>,
    thread: Value,
    rows: Vec<Value>,
    reads: usize,
    released: Option<Instant>,
    elapsed: Option<Duration>,
    capture: Value,
    completion: Value,
    updates: Vec<Value>,
}

struct Hub {
    trace: Mutex<Trace>,
    drain: bool,
    goal: Value,
    reading: Notify,
    continuing: Notify,
}

async fn read_goal(State(hub): State<Arc<Hub>>) -> Json<Value> {
    hub.trace.lock().unwrap().reads += 1;
    if hub.drain {
        hub.reading.notify_one();
        return std::future::pending().await;
    }
    Json(json!({"goal":hub.goal}))
}

async fn release(State(hub): State<Arc<Hub>>) -> &'static str {
    if !hub.drain {
        return "";
    }
    hub.reading.notified().await;
    hub.continuing.notified().await;
    hub.trace.lock().unwrap().released = Some(Instant::now());
    "event: ready\ndata: {\"seq\":1,\"release\":\"next\"}\n\n"
}

async fn post_hub(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    Json(match path.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":trace.claim.take()}),
        "synthetic/update" => {
            assert!(trace.completion.is_object());
            trace.updates.push(body);
            json!({"accepted":true})
        }
        _ if path.ends_with("/start-place") => json!({"reserved":true}),
        _ if path.ends_with("/started") || path.ends_with("/thread") => {
            trace.thread = body["thread_id"].clone();
            json!({"started":true,"accepted":true})
        }
        _ if path.ends_with("/renew") => json!({"lease_seconds":60}),
        _ if path.ends_with("/inputs") => json!({"messages":[]}),
        _ if path.ends_with("/events") => {
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], trace.rows.len() + 1);
                if event["kind"] == "message"
                    && event["payload"]["text"] == "Synthetic continuation"
                {
                    hub.continuing.notify_one();
                }
                trace.rows.push(event.clone());
            }
            json!({"ack_seq":trace.rows.len()})
        }
        _ if path.ends_with("/capture") => {
            assert!(trace.capture.is_null());
            trace.capture = body;
            json!({})
        }
        _ if path.ends_with("/complete") => {
            assert!(trace.completion.is_null());
            assert_eq!(body["last_seq"], trace.rows.len());
            trace.elapsed = trace.released.map(|instant| instant.elapsed());
            trace.completion = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

async fn run(
    root: &TempDir,
    id: &str,
    revision: &str,
    thread: Option<&str>,
    drain: bool,
) -> Result<Trace> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"capacity":1,"url":url,
            "integrations":{"follow":{"drain_timeout_seconds":1}}})
        .to_string(),
    )?;
    let goal = json!({"id":"g","updated_at":revision,"status":"active",
        "objective":"Complete the report"});
    let text = if drain {
        "Continue drafting"
    } else {
        "Finish the draft"
    };
    let claim = json!({"id":id,"bot":"ops","lane":"main","lease_seconds":60,
        "conversation":{"id":"room"},"message":{"id":id,"body":text},
        "task":{"id":"report","goal":{"goal_id":"g","objective":"Complete the report"}},
        "chat_goal":goal,"continue_thread":thread,
        "config":{"runtime":"codex","model":"synthetic","session":"task",
            "synthetic_case":"goal-drain","capture_stream":"on"}});
    let hub = Arc::new(Hub {
        drain,
        goal,
        reading: Notify::new(),
        continuing: Notify::new(),
        trace: Mutex::new(Trace {
            claim: Some(claim),
            ..Default::default()
        }),
    });
    let app = Router::new()
        .route("/api/v2/{*path}", post(post_hub))
        .route("/api/v2/runners/me/events", get(release))
        .route("/api/v2/attempts/{id}/goal", get(read_goal))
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
    if !drain {
        command.arg("--once");
    }
    let result = timeout(Duration::from_secs(16), command.output()).await;
    server.abort();
    let trace = std::mem::take(&mut *hub.trace.lock().unwrap());
    ensure!(
        result.is_ok(),
        "{id} timeout, reads={}, release={}, completion={}",
        trace.reads,
        trace.released.is_some(),
        trace.completion.is_object()
    );
    ensure!(result??.status.success(), "{id} runner failed");
    Ok(trace)
}

fn check_capture(capture: &Value, resume: bool, set: bool, drain: bool) -> Result<()> {
    assert_eq!(capture["provider"], "codex");
    assert_eq!(capture["truncated"], false);
    let lines = capture["frames"].as_str().context("missing capture")?;
    assert!(!lines.contains("Complete the report"));
    let frames = lines
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let methods = frames
        .iter()
        .filter_map(|row| {
            let method = row["frame"]["method"].as_str()?;
            if method.starts_with("turn/") || method.starts_with("thread/") {
                Some((row["dir"].as_str()?, method))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let open = if resume {
        "thread/resume"
    } else {
        "thread/start"
    };
    // The open RPC response releases the held batch. Its separate thread
    // notification is next in the pipe when the driver resumes reading.
    let mut expected = vec![("out", open)];
    if set {
        expected.extend([
            ("out", "thread/goal/set"),
            ("in", "thread/started"),
            ("in", "thread/goal/updated"),
            ("out", "turn/start"),
        ]);
    } else {
        expected.extend([("out", "turn/start"), ("in", "thread/started")]);
    }
    expected.extend([
        ("in", "turn/started"),
        ("in", "turn/completed"),
        ("in", "turn/started"),
    ]);
    if drain {
        expected.extend([
            ("out", "turn/interrupt"),
            ("in", "thread/goal/updated"),
            ("in", "thread/goal/cleared"),
        ]);
    } else {
        expected.push(("in", "thread/goal/updated"));
    }
    expected.push(("in", "turn/completed"));
    assert_eq!(methods, expected);
    Ok(())
}

fn check_binding(root: &TempDir, thread: &str, interrupted: bool, id: &str) -> Result<String> {
    let db = Connection::open_with_flags(
        root.path().join("runner-state/continuity.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut query = db.prepare(
        "SELECT thread, interrupted, cursor, digests FROM bindings JOIN prompts USING(slot)
         WHERE side=0 AND owner IS NULL AND proposal IS NULL",
    )?;
    let mut rows = query.query([])?;
    let row = rows.next()?.context("missing settled binding")?;
    assert_eq!(row.get::<_, String>(0)?, thread);
    assert_eq!(row.get::<_, bool>(1)?, interrupted);
    let cursor = row.get::<_, Option<String>>(2)?;
    let prompt: Value = serde_json::from_str(&row.get::<_, String>(3)?)?;
    if interrupted {
        assert!(cursor.is_none());
        assert!(prompt["digests"].as_object().unwrap().is_empty());
        assert!(prompt["context"].is_null());
    } else {
        assert_eq!(cursor.as_deref(), Some(id));
    }
    assert!(rows.next()?.is_none());
    let receipt = prompt["native_goal"].as_str().context("missing receipt")?;
    assert_eq!(receipt.len(), 64);
    Ok(receipt.to_owned())
}

#[tokio::test]
async fn repeated_updates_yield_the_same_active_goal_until_the_continuation_finishes() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let mut thread = None;
    let mut receipt = None;
    for (id, revision, drain, set, statuses) in [
        ("first", "one", true, true, vec!["active"]),
        ("again", "one", true, false, vec![]),
        ("finish", "one", false, false, vec!["met"]),
        ("changed", "two", false, true, vec!["active", "met"]),
    ] {
        let trace = run(&root, id, revision, thread.as_deref(), drain).await?;
        check_capture(&trace.capture, thread.is_some(), set, drain)?;
        let current = trace.thread.as_str().context("missing thread")?;
        assert_eq!(
            current,
            thread.get_or_insert_with(|| current.to_owned()).as_str()
        );
        let next = check_binding(&root, current, drain, id)?;
        if let Some(prior) = receipt.as_ref() {
            assert_eq!(prior == &next, !set);
        }
        receipt = Some(next);
        let goals = trace
            .rows
            .iter()
            .filter(|event| event["kind"] == "goal")
            .map(|event| {
                let payload = &event["payload"];
                assert_eq!(payload["goal_id"], "g");
                assert_eq!(payload["revision"], revision);
                payload["status"].as_str().unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(goals, statuses, "{id}");
        let yielded = trace
            .rows
            .iter()
            .filter(|event| event["kind"] == "status" && event["payload"]["yielded"].is_string())
            .count();
        let body = trace.completion;
        if drain {
            assert_eq!(trace.reads, 1);
            assert_eq!(trace.updates, [json!({"release":"next"})]);
            let elapsed = trace.elapsed.context("missing release or completion")?;
            assert!((Duration::from_millis(950)..Duration::from_secs(5)).contains(&elapsed));
            assert_eq!(yielded, 1);
            assert_eq!(body["outcome"], "interrupted");
            assert_eq!(body["text"], "");
            assert_eq!(body["yielded"], true);
            assert!(body["continues"].is_null());
            assert!(body["limited"].is_null());
        } else {
            assert!(trace.updates.is_empty());
            assert_eq!(yielded, 0);
            assert_eq!(body["outcome"], "completed");
            assert_eq!(body["text"], "Synthetic continuation");
            assert!(body["yielded"].is_null());
        }
    }
    Ok(())
}
