//! Runs the shipped command and its own synthetic Codex child against a
//! loopback hub. A fixture setting makes the wait for that child late or
//! unconfirmed. Nothing here signals or inspects a process.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, process::Command, time::timeout};

const LIMIT: Duration = Duration::from_secs(6);

#[derive(Default)]
struct Hub {
    offer: Option<Value>,
    started: Option<Instant>,
    events: Vec<Value>,
    /// The result, how long after the start it came, and the events by then.
    done: Vec<(Value, Duration, usize)>,
}

type Shared = Arc<Mutex<Hub>>;

async fn answer(
    State(hub): State<Shared>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    Json(match path.as_str() {
        "jobs/claim" => json!({"attempt":hub.offer.take()}),
        "attempts/one/started" => {
            hub.started = Some(Instant::now());
            json!({"started":true})
        }
        "attempts/one/start-place" => json!({"reserved":true}),
        "attempts/one/renew" => json!({"lease_seconds":60}),
        "attempts/one/inputs" => json!({"messages":[]}),
        "attempts/one/events" => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], hub.events.len() + 1);
                hub.events.push(row.clone());
            }
            json!({"ack_seq":hub.events.len()})
        }
        "attempts/one/complete" => {
            let after = hub.started.unwrap().elapsed();
            let events = hub.events.len();
            hub.done.push((body, after, events));
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

struct Outcome {
    result: Value,
    after: Duration,
    reports: Vec<Value>,
}

/// Run one Codex turn to its completion.
async fn turn(case: &str, control: &str) -> Result<Outcome> {
    let hub = Shared::default();
    hub.lock().unwrap().offer = Some(json!({
        "id":"one","bot":"ops","lane":"main","lease_seconds":60,
        "conversation":{"id":"demo"},
        "message":{"id":"one","from_actor":"human:test","body":"reply"},
        "config":{"runtime":"codex","model":"synthetic","synthetic_case":case}
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(answer))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .with_state(hub.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    ensure!(address.port() >= 1024, "expected an unprivileged port");
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let root = tempfile::tempdir()?;
    let config = root.path().join("runner.json");
    let settings = json!({
        "synthetic":true, "url":format!("http://{address}"), "capacity":1,
        "integrations":{"faults":{"synthetic":true,"codex_reaper":control}}
    });
    std::fs::write(&config, settings.to_string())?;
    let output = timeout(
        Duration::from_secs(25),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    let output = output??;
    ensure!(
        output.status.success(),
        "unexpected runner status: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut hub = hub.lock().unwrap();
    assert_eq!(hub.done.len(), 1, "one completion");
    let (result, after, events) = hub.done.remove(0);
    assert_eq!(events, hub.events.len(), "nothing follows the completion");
    let reports = hub
        .events
        .iter()
        .filter(|row| {
            row["payload"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("process cleanup incomplete"))
        })
        .map(|row| {
            assert_eq!(row["kind"], "diagnostic");
            assert!(row["payload"].get("leftover_processes").is_none());
            row["payload"]["text"].clone()
        })
        .collect();
    Ok(Outcome {
        result,
        after,
        reports,
    })
}

#[tokio::test]
async fn a_pending_reaper_holds_the_attempt_for_only_six_seconds() -> Result<()> {
    let ended = turn("limit", "pending").await?;
    assert_eq!(
        ended.reports,
        [
            "Codex process cleanup incomplete. Timed out waiting for the Codex app-server to be reaped."
        ]
    );
    assert_eq!(ended.result["outcome"], "failed");
    assert!(ended.after >= LIMIT, "{:?}", ended.after);
    Ok(())
}

#[tokio::test]
async fn an_interrupted_wait_is_reported_without_a_count_or_a_delay() -> Result<()> {
    let ended = turn("limit", "interrupted").await?;
    assert_eq!(
        ended.reports,
        ["Codex process cleanup incomplete. Could not reap the Codex app-server."]
    );
    assert_eq!(ended.result["outcome"], "failed");
    assert!(ended.after < LIMIT, "{:?}", ended.after);
    Ok(())
}

#[tokio::test]
async fn a_reaped_child_leaves_no_cleanup_report() -> Result<()> {
    // The first child is still running when its turn fails. The second has
    // already exited and been reaped.
    for case in ["limit", "crash"] {
        let ended = turn(case, "success").await?;
        assert!(ended.reports.is_empty(), "{case}: {:?}", ended.reports);
        assert_eq!(ended.result["outcome"], "failed", "{case}");
        assert!(ended.after < LIMIT, "{case}: {:?}", ended.after);
    }
    Ok(())
}

#[tokio::test]
async fn a_parked_child_is_not_waited_for() -> Result<()> {
    let ended = turn("ok", "pending").await?;
    assert!(ended.reports.is_empty(), "{:?}", ended.reports);
    assert_eq!(ended.result["outcome"], "completed");
    assert!(ended.after < LIMIT, "{:?}", ended.after);
    Ok(())
}
