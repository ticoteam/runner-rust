//! Observe the synthetic turn's capture between its final events and result.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Attempt {
    last_seq: Value,
    sequence: Vec<String>,
    capture: Value,
    result: Value,
}

#[derive(Default)]
struct Hub {
    queue: VecDeque<Value>,
    attempts: BTreeMap<String, Attempt>,
}

async fn handle(
    State(shared): State<Arc<Mutex<Hub>>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut hub = shared.lock().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    let mut status = StatusCode::OK;
    let reply = match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":hub.queue.pop_front()}),
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => json!({"started":true}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", id, action @ ("events" | "capture" | "complete")] => {
            let turn = hub.attempts.entry((*id).into()).or_default();
            turn.sequence.push((*action).into());
            match *action {
                "events" => {
                    let events = body["events"].as_array().unwrap();
                    turn.last_seq = events.last().unwrap()["seq"].clone();
                    json!({"ack_seq":turn.last_seq})
                }
                "capture" => {
                    let key = headers["idempotency-key"].to_str().unwrap();
                    assert_eq!(key, format!("capture:{id}"));
                    turn.capture = body;
                    if *id == "refused" {
                        status = StatusCode::SERVICE_UNAVAILABLE;
                    }
                    json!({})
                }
                _ => {
                    turn.result = body;
                    json!({"accepted":true})
                }
            }
        }
        _ => json!({}),
    };
    (status, Json(reply))
}

fn claim(id: &str, runtime: &str, flag: Value) -> Value {
    json!({"id":id,"bot":"ops","lane":id,"lease_seconds":60,
        "config":{"runtime":runtime,"model":"synthetic","capture_stream":flag},
        "message":{"id":id,"from_actor":"human:test","body":"prompt-canary"},
        "conversation":{"id":"demo"}})
}

#[tokio::test]
async fn capture_is_optional_ordered_and_best_effort_across_fallback() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let mut limited = claim("limited", "codex", json!("on"));
    limited["config"]["synthetic_case"] = json!("limit");
    limited["config"]["fallback"] = json!({"runtime":"claude","model":"fixture"});
    let shared = Arc::new(Mutex::new(Hub {
        queue: VecDeque::from([
            // The later Codex limit holds that account for the rest of this run.
            claim("off", "codex", json!(true)),
            limited,
            claim("refused", "claude", json!("on")),
            claim("unsupported", "pi", json!("on")),
        ]),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(handle))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(20),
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
        assert!(!String::from_utf8_lossy(&bytes).contains("prompt-canary"));
    }
    let hub = shared.lock().unwrap();
    assert_eq!(hub.attempts.len(), 4);
    for (id, turn) in &hub.attempts {
        assert_eq!(turn.result["outcome"], "completed", "attempt {id}");
        assert_eq!(turn.result["last_seq"], turn.last_seq);
        assert!(turn.result.get("frames").is_none());
        let mut order = turn.sequence.iter().map(String::as_str).peekable();
        assert_eq!(order.next(), Some("events"));
        while order.next_if_eq(&"events").is_some() {}
        if matches!(id.as_str(), "off" | "unsupported") {
            assert!(turn.capture.is_null());
        } else {
            assert_eq!(order.next(), Some("capture"));
            let trace = &turn.capture;
            assert_eq!(trace["truncated"], false);
            assert_eq!(trace["dropped_bytes"], 0);
            let lines = trace["frames"].as_str().unwrap();
            assert!(!lines.contains("prompt-canary"));
            assert!(!lines.contains(root.path().to_string_lossy().as_ref()));
            assert!(lines.ends_with('\n'));
            let rows: Vec<Value> = lines
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            let starts: Vec<_> = rows
                .iter()
                .filter(|row| row["dir"] == "start")
                .map(|row| row["provider"].as_str().unwrap())
                .collect();
            if id == "limited" {
                assert_eq!(starts, ["codex", "claude"]);
                assert_eq!(rows[1]["frame"]["method"], "initialize");
            } else {
                assert_eq!(starts, ["claude"]);
            }
            assert_eq!(trace["provider"], starts[0]);
            assert_eq!(rows[1]["dir"], "out");
            assert!(rows.iter().any(|row| row["dir"] == "in"));
            assert!(rows.iter().all(|row| row["ms"].is_u64()));
        }
        assert_eq!(order.next(), Some("complete"));
        assert_eq!(order.next(), None);
    }
    Ok(())
}
