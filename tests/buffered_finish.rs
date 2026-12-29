//! Exercise the CLI, its renewal thread and a child with a gated final answer.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::state;
use serde_json::{Value, json};
use std::{
    fs,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    process::Command,
    sync::Notify,
    time::{sleep, timeout},
};

const EXPIRED: &str = "Computer lost or heartbeat stopped (execution lease expired)";

#[derive(Default)]
struct Trace {
    claim: Option<Value>,
    requests: Vec<String>,
    rows: Vec<Value>,
    refusal: Option<(Instant, usize)>,
    results: Vec<(Instant, Value)>,
}

struct Hub {
    refuse: &'static str,
    first_delta: Notify,
    refused: Notify,
    trace: Mutex<Trace>,
}

fn goal() -> Value {
    json!({"id":"g","updated_at":"first","status":"active","objective":"Finish this reply"})
}

async fn request(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let operation = path.strip_prefix("attempts/one/").unwrap_or(&path);
    // The goal monitor can issue its first GET before the provider replies.
    // Refuse only once the active turn has uploaded part of its answer.
    let first_refusal = operation == hub.refuse && hub.trace.lock().unwrap().refusal.is_none();
    if first_refusal {
        hub.first_delta.notified().await;
    }
    let mut trace = hub.trace.lock().unwrap();
    if operation != path {
        trace.requests.push(operation.into());
    }
    if operation == hub.refuse {
        if first_refusal {
            trace.refusal = Some((Instant::now(), trace.requests.len()));
            hub.refused.notify_one();
        }
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":{"code":"stale_lease"}})),
        );
    }
    let body = body.map_or(Value::Null, |Json(value)| value);
    let reply = match operation {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":trace.claim.take()}),
        "start-place" => json!({"reserved":true}),
        "started" => json!({"started":true}),
        "goal" => json!({"goal":goal()}),
        "renew" => json!({"lease_seconds":4}),
        "inputs" => json!({"messages":[]}),
        "events" => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], trace.rows.len() + 1);
                if row["kind"] == "delta" {
                    hub.first_delta.notify_one();
                }
                trace.rows.push(row.clone());
            }
            json!({"ack_seq":trace.rows.len()})
        }
        "complete" => {
            assert_eq!(headers["idempotency-key"], "complete:one");
            trace.results.push((Instant::now(), body));
            json!({"accepted":true})
        }
        _ => json!({}),
    };
    (StatusCode::OK, Json(reply))
}

async fn exercise(refuse: &'static str, finish: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    state::write(&config, &json!({"synthetic":true,"capacity":1,"url":url}))?;
    let mut claim = json!({
        "id":"one","bot":"ops","lane":"one","conversation":{"id":"demo"},
        "message":{"id":"one","from_actor":"human:test","body":"reply"},
        "config":{"runtime":"codex","model":"synthetic","synthetic_case":"buffered-finish"},
        "lease_seconds":4
    });
    if finish && refuse != "inputs" {
        claim["chat_goal"] = goal();
    }
    let hub = Arc::new(Hub {
        refuse,
        first_delta: Notify::new(),
        refused: Notify::new(),
        trace: Mutex::new(Trace {
            claim: Some(claim),
            ..Default::default()
        }),
    });
    let app = Router::new()
        .route("/api/v2/{*path}", post(request).get(request))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let mut runner = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .arg("--config")
        .arg(&config)
        .args(["run", "--once"])
        .spawn()?;
    timeout(Duration::from_secs(8), hub.refused.notified()).await?;
    let store = root.path().join("runner-state");
    if finish {
        // Cross another input/goal polling interval and the next renewal
        // for an inputs refusal. No new request should start in this gap.
        sleep(Duration::from_millis(1800)).await;
        let mut dirs = fs::read_dir(store.join("work"))?;
        let work = dirs.next().context("missing provider folder")??;
        assert!(dirs.next().is_none());
        fs::write(work.path().join(".finish-synthetic-turn"), b"")?;
    }
    let status = timeout(Duration::from_secs(16), runner.wait()).await??;
    server.abort();
    assert!(status.success());
    let trace = hub.trace.lock().unwrap();
    let (lost, offset) = trace.refusal.unwrap();
    assert_eq!(trace.requests.iter().filter(|p| *p == refuse).count(), 1);
    if finish && refuse == "renew" {
        assert!(trace.requests[..offset].iter().any(|p| p == "goal"));
        let reads = trace.requests[..offset]
            .iter()
            .map(String::as_str)
            .filter(|op| matches!(*op, "goal" | "inputs"))
            .collect::<Vec<_>>();
        assert!(reads.starts_with(&["goal", "inputs"]), "{reads:?}");
    }
    if refuse == "goal" {
        // A concurrent POST could otherwise get to the hub before the
        // refusal and escape the post-refusal check below.
        assert!(
            !trace.requests.iter().any(|op| op == "inputs"),
            "{:?}",
            trace.requests
        );
    }
    let late = &trace.requests[offset..];
    assert_eq!(late.last().map(String::as_str), Some("complete"));
    assert!(
        late[..late.len() - 1].iter().all(|p| p == "events"),
        "{late:?}"
    );
    assert_eq!(trace.results.len(), 1);
    let (at, body) = &trace.results[0];
    assert_eq!(body["last_seq"], trace.rows.len());
    let deltas: String = trace
        .rows
        .iter()
        .filter(|row| row["kind"] == "delta")
        .map(|row| row["payload"]["text"].as_str().unwrap())
        .collect();
    let messages: Vec<_> = trace
        .rows
        .iter()
        .filter(|row| row["kind"] == "message")
        .collect();
    if finish {
        assert_eq!(deltas, "Buffered Synthetic reply");
        assert_eq!(body["outcome"], "completed");
        assert_eq!(body["text"], "Synthetic reply");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["payload"]["text"], body["text"]);
        assert_eq!(messages[0]["payload"]["final"], true);
    } else {
        assert_eq!(deltas, "Buffered ");
        assert!(at.duration_since(lost) >= Duration::from_secs(10));
        assert_eq!(body["outcome"], "interrupted");
        assert_eq!(body["text"], "");
        assert!(messages.is_empty());
        assert!(
            trace.rows.iter().any(|row| {
                row["kind"] == "diagnostic" && row["payload"]["end_reason"] == EXPIRED
            })
        );
    }
    let db = rusqlite::Connection::open(store.join("runner.sqlite"))?;
    let (phase, ack): (String, i64) = db.query_row(
        "SELECT phase, ack FROM attempts WHERE id='one'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(phase, "synced");
    assert_eq!(usize::try_from(ack)?, trace.rows.len());
    Ok(())
}

#[tokio::test]
async fn refused_renewal_keeps_the_answer_without_more_goal_or_input_reads() -> Result<()> {
    exercise("renew", true).await
}

#[tokio::test]
async fn refused_inputs_stop_polling_and_renewal_while_output_drains() -> Result<()> {
    exercise("inputs", true).await
}

#[tokio::test]
async fn refused_goal_read_keeps_the_answer() -> Result<()> {
    exercise("goal", true).await
}

#[tokio::test]
async fn partial_output_alone_expires_and_reports_the_loss() -> Result<()> {
    exercise("renew", false).await
}
