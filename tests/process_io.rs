//! Real pipes between the development binary and its own Codex fixture.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Hub {
    cases: VecDeque<&'static str>,
    tails: Vec<String>,
    completed: BTreeMap<String, Value>,
    leaked: bool,
}

async fn reply(
    State(shared): State<Arc<Mutex<Hub>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = shared.lock().unwrap();
    hub.leaked |= body.to_string().contains("private-fixture-data");
    let parts: Vec<_> = route.split('/').collect();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => {
            let attempt = hub.cases.pop_front().map(|case| {
                json!({"id":case,"lane":case,"bot":"demo","lease_seconds":60,
                    "config":{"runtime":"codex","model":"synthetic","synthetic_case":case},
                    "conversation":{"id":"room"},
                    "message":{"id":case,"body":"hello","from_actor":"human:test"}})
            });
            json!({"attempt":attempt})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => json!({"started":true}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", id, "events"] => {
            let events = body["events"].as_array().unwrap();
            for event in events {
                if let Some(tail) = event["payload"]["stderr_tail"].as_str() {
                    assert_eq!(*id, "stderr-crash");
                    assert_eq!(event["kind"], "diagnostic");
                    hub.tails.push(tail.to_owned());
                }
            }
            json!({"ack_seq":events.last().unwrap()["seq"]})
        }
        ["attempts", id, "complete"] => {
            hub.completed.insert((*id).into(), body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn lost_stdout_and_stderr_flood_do_not_block_the_next_claim() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let shared = Arc::new(Mutex::new(Hub {
        cases: VecDeque::from([
            "stderr-crash",
            #[cfg(unix)]
            "closed-stdout",
            "ok",
        ]),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(reply))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // The fixture that closed stdout holds its process open for 30 seconds.
    let result = timeout(
        Duration::from_secs(15),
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
    let output = result??;
    ensure!(output.status.success());
    for bytes in [output.stdout, output.stderr] {
        assert!(!String::from_utf8_lossy(&bytes).contains("private-fixture-data"));
    }
    let hub = shared.lock().unwrap();
    assert!(!hub.leaked);
    let crash = &hub.completed["stderr-crash"];
    assert_eq!(crash["outcome"], "failed");
    assert_eq!(crash["text"], "Process exited (exit code 9)");
    assert_eq!(
        hub.tails.last().map(String::as_str),
        Some("[oversized stderr line omitted]\n[redacted]\nSynthetic provider fault")
    );
    #[cfg(unix)]
    assert_eq!(hub.completed["closed-stdout"]["outcome"], "failed");
    assert_eq!(hub.completed["ok"]["outcome"], "completed");
    Ok(())
}
