//! A managed child waits for three input reads on a real SSE connection.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::get,
};
use futures_util::stream;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{Notify, mpsc},
    time::{Instant, sleep, timeout},
};

#[derive(Default)]
struct Evidence {
    claimed: bool,
    reads: Vec<Instant>,
    acks: usize,
    result: Value,
}

#[derive(Clone)]
struct Hub {
    state: Arc<Mutex<Evidence>>,
    events: Arc<Mutex<Option<mpsc::Receiver<Event>>>>,
    read: Arc<Notify>,
    release: Arc<Notify>,
}

async fn events(State(hub): State<Hub>) -> Response {
    let Some(rx) = hub.events.lock().unwrap().take() else {
        return StatusCode::CONFLICT.into_response();
    };
    Sse::new(stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|event| (Ok::<_, Infallible>(event), rx))
    }))
    .into_response()
}

async fn route(State(hub): State<Hub>, uri: Uri, bytes: Bytes) -> Response {
    if uri.path() == "/api/v2/attempts/quiet/inputs" {
        let count = {
            let mut seen = hub.state.lock().unwrap();
            seen.reads.push(Instant::now());
            seen.reads.len()
        };
        hub.read.notify_one();
        match count {
            1 => return Json(json!({"messages":[]})).into_response(),
            2 => {
                hub.release.notified().await;
                return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))).into_response();
            }
            _ => {
                return Json(
                    json!({"messages":[{"id":"m","from_actor":"human:fixture","body":"finish"}]}),
                )
                .into_response();
            }
        }
    }
    let mut seen = hub.state.lock().unwrap();
    let result = match uri.path() {
        "/api/v2/runners/desired" => json!({}),
        "/api/v2/runners/assignments" => json!([{"bot":"ops","config":{"runtime":"codex"}}]),
        "/api/v2/runners/heartbeat" => json!({"turns_at_once":1}),
        "/api/v2/jobs/claim" if !seen.claimed => {
            seen.claimed = true;
            json!({"attempt":{"id":"quiet","bot":"ops","lane":"main","lease_seconds":60,
                "conversation":{"id":"demo"},"message":{"id":"first","body":"wait"},
                "config":{"runtime":"codex","model":"fixture","synthetic_case":"steer"}}})
        }
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/attempts/quiet/start-place" => json!({"reserved":true}),
        "/api/v2/attempts/quiet/started" => json!({"started":true}),
        "/api/v2/attempts/quiet/inputs/m/ack" => {
            seen.acks += 1;
            json!({})
        }
        "/api/v2/attempts/quiet/events" => {
            let rows: Value = serde_json::from_slice(&bytes).unwrap();
            json!({"ack_seq":rows["events"].as_array().unwrap().last().unwrap()["seq"]})
        }
        "/api/v2/attempts/quiet/complete" => {
            seen.result = serde_json::from_slice(&bytes).unwrap();
            json!({})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(result).into_response()
}

#[tokio::test]
async fn live_stream_scopes_work_coalesces_a_burst_and_retries_a_failed_read() -> Result<()> {
    let root = tempfile::tempdir()?;
    let config = root.path().join("config.json");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    std::fs::write(
        &config,
        json!({"url":url,"capacity":1,"synthetic":true}).to_string(),
    )?;
    let (tx, rx) = mpsc::channel(32);
    let hub = Hub {
        state: Default::default(),
        events: Arc::new(Mutex::new(Some(rx))),
        read: Default::default(),
        release: Default::default(),
    };
    tx.send(Event::default().event("ready").data(r#"{"seq":1}"#))
        .await?;
    let app = Router::new()
        .route("/api/v2/runners/me/events", get(events))
        .fallback(route)
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut child = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .arg("--config")
        .arg(config)
        .args(["run", "--once"])
        .spawn()?;
    let check = timeout(Duration::from_secs(12), async {
        hub.read.notified().await;
        let work = |bot: &str| {
            Event::default()
                .event("runner")
                .data(json!({"kind":"work","bots":[bot]}).to_string())
        };
        tx.send(work("other")).await?;
        sleep(Duration::from_millis(1600)).await;
        assert_eq!(hub.state.lock().unwrap().reads.len(), 1);
        for _ in 0..20 {
            tx.send(work("ops")).await?;
        }
        hub.read.notified().await;
        hub.release.notify_one();
        hub.read.notified().await;
        ensure!(child.wait().await?.success(), "runner failed");
        Ok::<_, anyhow::Error>(())
    })
    .await;
    server.abort();
    check??;
    let seen = hub.state.lock().unwrap();
    assert_eq!(seen.reads.len(), 3);
    assert!(seen.reads[1] - seen.reads[0] >= Duration::from_millis(1600));
    assert!(seen.reads[2] - seen.reads[1] >= Duration::from_millis(900));
    assert_eq!(seen.acks, 1);
    assert_eq!(seen.result["outcome"], "completed");
    Ok(())
}
