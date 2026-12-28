//! End a managed turn while it still holds human follow-ups. A loopback hub
//! and the runner's own synthetic child stand in for everything external.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::state;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path as FilePath,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    process::Command,
    sync::Notify,
    time::{sleep, timeout},
};

const STOPPED: &str = "Stopped by a person";

#[derive(Clone, Copy, PartialEq)]
enum End {
    /// Refuse the first renewal, once the child has the first follow-up.
    Renewal,
    /// Refuse the acknowledgment of a follow-up the child has read.
    Ack,
    /// Take the acknowledgment, then answer the next renewal with a stop.
    Stop,
}

#[derive(Default)]
struct Trace {
    claim: Option<Value>,
    requests: Vec<String>,
    rows: Vec<Value>,
    ack_keys: Vec<String>,
    lost_at: Option<usize>,
    results: Vec<Value>,
}

struct Hub {
    end: End,
    messages: Vec<Value>,
    first_delta: Notify,
    lost: Notify,
    trace: Mutex<Trace>,
}

impl Hub {
    fn refuse(&self, trace: &mut Trace) -> (StatusCode, Json<Value>) {
        if trace.lost_at.is_none() {
            trace.lost_at = Some(trace.requests.len());
            self.lost.notify_one();
        }
        (
            StatusCode::CONFLICT,
            Json(json!({"error":{"code":"stale_lease"}})),
        )
    }
}

async fn request(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let operation = path.strip_prefix("attempts/queued/").unwrap_or(&path);
    if operation == "renew" && hub.end == End::Renewal {
        // The child sends its only delta after it receives the follow-up.
        hub.first_delta.notified().await;
        let mut trace = hub.trace.lock().unwrap();
        trace.requests.push(operation.into());
        return hub.refuse(&mut trace);
    }
    let mut trace = hub.trace.lock().unwrap();
    if operation != path {
        trace.requests.push(operation.into());
    }
    let body = body.map_or(Value::Null, |Json(value)| value);
    let reply = match operation {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":trace.claim.take()}),
        "start-place" => json!({"reserved":true}),
        "started" => json!({"started":true}),
        "renew" => json!({"lease_seconds":4,"stop":!trace.ack_keys.is_empty(),
            "stop_reason":STOPPED}),
        // Every read repeats the whole batch, as an unacknowledged one would.
        "inputs" => json!({"messages":hub.messages}),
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
            assert_eq!(headers["idempotency-key"], "complete:queued");
            trace.results.push(body);
            json!({"accepted":true})
        }
        ack if ack.ends_with("/ack") => {
            let key = headers["idempotency-key"].to_str().unwrap().to_owned();
            trace.ack_keys.push(key);
            if hub.end == End::Ack {
                return hub.refuse(&mut trace);
            }
            json!({})
        }
        _ => json!({}),
    };
    (StatusCode::OK, Json(reply))
}

fn message(id: &str, body: &str) -> Value {
    json!({"id":id,"from_actor":"human:test","body":body})
}

/// Let the held child finish. It waits for this file in its own folder.
fn release(store: &FilePath) -> Result<()> {
    let mut dirs = fs::read_dir(store.join("work"))?;
    let work = dirs.next().context("missing provider folder")??;
    assert!(dirs.next().is_none());
    fs::write(work.path().join(".finish-synthetic-turn"), b"")?;
    Ok(())
}

struct Outcome {
    trace: Trace,
    result: Value,
    /// Every local input row, by message ID.
    phases: Vec<(String, String)>,
}

/// Run one claim to its end and check what every ending has in common.
async fn exercise(end: End, runtime: &str, case: &str, messages: Vec<Value>) -> Result<Outcome> {
    let root = tempfile::tempdir()?;
    let store = root.path().join("runner-state");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    state::write(&config, &json!({"synthetic":true,"capacity":1,"url":url}))?;
    // The first renewal comes at half of the lease. Leave the input read,
    // which starts after one second, ample time to reach the child before it.
    let lease = if end == End::Stop { 4 } else { 8 };
    let claim = json!({
        "id":"queued","bot":"ops","lane":"queued","conversation":{"id":"demo"},
        "message":message("m-0", "Summarize June."),
        "config":{"runtime":runtime,"model":"synthetic","synthetic_case":case},
        "lease_seconds":lease
    });
    let hub = Arc::new(Hub {
        end,
        messages,
        first_delta: Notify::new(),
        lost: Notify::new(),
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
    if end == End::Renewal {
        timeout(Duration::from_secs(12), hub.lost.notified()).await?;
        // Cross another input interval. Nothing new may be asked in it.
        sleep(Duration::from_millis(1500)).await;
        release(&store)?;
    }
    let status = timeout(Duration::from_secs(20), runner.wait()).await??;
    server.abort();
    assert!(status.success());

    let trace = std::mem::take(&mut *hub.trace.lock().unwrap());
    assert_eq!(trace.requests.iter().filter(|r| *r == "started").count(), 1);
    if let Some(offset) = trace.lost_at {
        assert_eq!(trace.requests.last().map(String::as_str), Some("complete"));
        let late = &trace.requests[offset..trace.requests.len() - 1];
        assert!(late.iter().all(|r| r == "events"), "{late:?}");
    }
    let [result] = trace.results.as_slice() else {
        panic!("expected one result, got {:?}", trace.results);
    };
    let result = result.clone();
    assert_eq!(result["last_seq"], trace.rows.len());

    let db = Connection::open_with_flags(
        store.join("runner.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let (ack, saved): (i64, String) = db.query_row(
        "SELECT ack, completion FROM attempts WHERE id='queued' AND phase='synced' AND ack=?1",
        [i64::try_from(trace.rows.len())?],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(usize::try_from(ack)?, trace.rows.len());
    assert_eq!(serde_json::from_str::<Value>(&saved)?, result);
    let mut query = db.prepare(
        "SELECT message_id, phase FROM inputs WHERE attempt_id='queued' ORDER BY message_id",
    )?;
    let phases = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Outcome {
        trace,
        result,
        phases,
    })
}

fn phases(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(id, phase)| ((*id).to_owned(), (*phase).to_owned()))
        .collect()
}

/// The child refuses the first follow-up before or after the lease is lost.
/// In the second order the other one is still waiting inside the runner.
#[tokio::test]
async fn refused_and_waiting_inputs_survive_a_lost_lease_without_another_turn() -> Result<()> {
    for case in ["refuse-hold", "refuse-late"] {
        let batch = vec![message("m-1", "Add July."), message("m-2", "Add August.")];
        let run = exercise(End::Renewal, "codex", case, batch)
            .await
            .with_context(|| case)?;
        // The child exits with an error if it is given a second turn.
        assert_eq!(run.result["outcome"], "completed", "{case}");
        assert_eq!(run.result["text"], "Synthetic reply", "{case}");
        assert_eq!(run.result["undelivered"], json!(["m-1", "m-2"]), "{case}");
        assert!(run.trace.ack_keys.is_empty(), "{case}");
        assert_eq!(
            run.phases,
            phases(&[("m-1", "carried"), ("m-2", "carried")]),
            "{case}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_acknowledgment_refused_as_stale_still_reads_out_the_turn() -> Result<()> {
    let batch = vec![message("m-1", "Add July.")];
    let run = exercise(End::Ack, "codex", "steer", batch).await?;
    assert_eq!(run.result["outcome"], "completed");
    // The child did read it. Reporting it undelivered would run it twice.
    assert!(run.result.get("undelivered").is_none());
    assert_eq!(run.trace.ack_keys, ["input-ack:queued:m-1"]);
    assert_eq!(run.phases, phases(&[("m-1", "applied")]));
    Ok(())
}

#[tokio::test]
async fn stop_records_the_message_pi_queued_and_starts_nothing_for_it() -> Result<()> {
    let body = format!("Add July. {}", "Synthetic renewal line. ".repeat(150));
    let batch = vec![message("m-1", &body)];
    let run = exercise(End::Stop, "pi", "pi-queue-stop", batch).await?;
    assert_eq!(run.result["outcome"], "interrupted");
    assert_eq!(run.result["text"], STOPPED);
    // Pi took the message, so it was acknowledged once and is not carried.
    assert_eq!(run.trace.ack_keys, ["input-ack:queued:m-1"]);
    assert!(run.result.get("undelivered").is_none());
    assert_eq!(run.phases, phases(&[("m-1", "applied")]));
    let notes: Vec<_> = run
        .trace
        .rows
        .iter()
        .filter(|row| row["kind"] == "diagnostic")
        .filter_map(|row| row["payload"]["text"].as_str())
        .filter(|text| text.starts_with("Stop cleared"))
        .collect();
    assert_eq!(
        notes,
        [format!(
            "Stop cleared 1 queued message the agent had not read:\n\nhuman:test: {body}"
        )]
    );
    // The child replies if an abort finds anything left in its queue.
    assert!(!run.trace.rows.iter().any(|row| row["kind"] == "message"));
    Ok(())
}
