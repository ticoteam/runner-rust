//! A temporary hub loses both replies to one completion. The same continuous
//! supervisor must make progress and replay the result on maintenance.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{get, post},
};
use futures_util::stream;
use runner_rust::{
    delivery::Delivery,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, sync::Notify, time::timeout};

#[derive(Default)]
struct Trace {
    queue: VecDeque<&'static str>,
    starts: Vec<String>,
    events: BTreeMap<String, Vec<u64>>,
    completions: Vec<(String, Bytes)>,
    beats: usize,
    post_beats: Vec<usize>,
    flushed: Vec<usize>,
    neighbor_posts: usize,
    neighbor_active_on_replay: bool,
    stop: bool,
}

#[derive(Default)]
struct Hub {
    trace: Mutex<Trace>,
    heartbeat: Notify,
    recovered: Notify,
}

async fn hints(State(hub): State<Arc<Hub>>) -> impl IntoResponse {
    Sse::new(stream::unfold(hub, |hub| async move {
        hub.heartbeat.notified().await;
        let event = Event::default()
            .event("runner")
            .data(r#"{"kind":"capacity"}"#);
        Some((Ok::<_, Infallible>(event), hub))
    }))
}

async fn post_request(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    // With one worker slot, reaching the second receipt proves the deferred
    // turn released capacity. Keep this receipt outstanding during recovery.
    if path == "attempts/neighbor/complete" {
        hub.trace.lock().unwrap().neighbor_posts += 1;
        hub.heartbeat.notify_one();
        hub.recovered.notified().await;
        return Json(json!({"accepted":true})).into_response();
    }
    let mut trace = hub.trace.lock().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    let answer = match parts.as_slice() {
        ["runners", "heartbeat"] => {
            trace.beats += 1;
            json!({"turns_at_once":1,"restart":trace.stop})
        }
        ["jobs", "claim"] => {
            let attempt = trace.queue.pop_front().map(|id| {
                json!({"id":id,"bot":"ops","lane":id,"lease_seconds":60,
                    "config":{"runtime":"pi","model":"synthetic","synthetic_case":"ok"},
                    "message":{"id":id,"from_actor":"human:test","body":"reply"},
                    "conversation":{"id":id}})
            });
            if attempt.is_none() && trace.completions.len() >= 3 {
                trace.stop = true;
                hub.heartbeat.notify_one();
            }
            json!({"attempt":attempt})
        }
        ["attempts", id, "started"] => {
            trace.starts.push(id.to_string());
            json!({"started":true})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "thread"] => json!({"accepted":true}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", id, "events"] => {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let events = trace.events.entry(id.to_string()).or_default();
            for row in body["events"].as_array().unwrap() {
                events.push(row["seq"].as_u64().unwrap());
            }
            json!({"ack_seq":events.last()})
        }
        ["attempts", "deferred", "complete"] => {
            let key = headers["idempotency-key"].to_str().unwrap().to_owned();
            let beat = trace.beats;
            let flushed = trace.events.get("deferred").map_or(0, Vec::len);
            trace.post_beats.push(beat);
            trace.flushed.push(flushed);
            trace.completions.push((key, bytes));
            if trace.completions.len() <= 2 {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"error":{"code":"response_lost"}})),
                )
                    .into_response();
            }
            trace.neighbor_active_on_replay = trace.neighbor_posts == 1;
            hub.recovered.notify_one();
            json!({"accepted":true})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(answer).into_response()
}

async fn exercise(startup: bool) -> Result<()> {
    let hub = Arc::new(Hub::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    state::write(&path, &json!({"synthetic":true,"url":url,"capacity":1}))?;
    let store = Config::open(&path)?.store()?;
    if startup {
        let stream = Delivery::default().start(&store.0, "deferred", |_| std::future::pending())?;
        stream.append("status", json!({"waiting":""})).await?;
        stream.abort().await;
        state::write(
            &store.pending("deferred")?,
            &json!({"outcome":"completed","text":"saved reply"}),
        )?;
    } else {
        hub.trace.lock().unwrap().queue = ["deferred", "neighbor"].into();
    }
    let app = Router::new()
        .route("/api/v2/{*path}", post(post_request))
        .route("/api/v2/runners/me/events", get(hints))
        .route("/api/v2/config", get(|| async { Json(json!({})) }))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([{"bot":"ops","config":{"runtime":"pi"}}])) }),
        )
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(25),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .arg("--config")
            .arg(&path)
            .arg("run")
            .output(),
    )
    .await;
    server.abort();
    let output = output??;
    ensure!(
        output.status.success(),
        "continuous supervisor exited early ({:?})",
        output.status.code()
    );
    let trace = hub.trace.lock().unwrap();
    assert!(trace.stop);
    assert_eq!(trace.completions.len(), 3);
    assert!(trace.post_beats[2] > trace.post_beats[1]);
    let (key, body) = &trace.completions[0];
    assert_eq!(key, "complete:deferred");
    for row in &trace.completions[1..] {
        assert_eq!(row, &trace.completions[0]);
    }
    let result: Value = serde_json::from_slice(body)?;
    assert_eq!(result["outcome"], "completed");
    let seq = &trace.events["deferred"];
    assert!(!seq.is_empty());
    assert!(seq.iter().copied().eq(1..=seq.len() as u64));
    assert_eq!(result["last_seq"], seq.len());
    assert_eq!(trace.flushed, [seq.len(); 3]);
    assert!(!store.pending("deferred")?.try_exists()?);
    assert_eq!(state::read::<Value>(&store.done("deferred")?)?, result);
    if startup {
        assert_eq!(trace.post_beats[..2], [0, 0]);
        assert!(trace.starts.is_empty());
        assert_eq!(seq, &[1]);
        assert_eq!(result["text"], "saved reply");
    } else {
        assert_eq!(trace.starts, ["deferred", "neighbor"]);
        assert_eq!(trace.neighbor_posts, 1);
        assert!(trace.neighbor_active_on_replay);
        assert_eq!(result["text"], "Synthetic reply");
        assert!(store.done("neighbor")?.try_exists()?);
        let db = rusqlite::Connection::open(store.0.join("runner.sqlite"))?;
        let synced: usize = db.query_row(
            "SELECT count(*) FROM attempts WHERE phase='synced' AND id IN ('deferred','neighbor')",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(synced, 2);
    }
    Ok(())
}

#[tokio::test]
async fn startup_completion_survives_two_unavailable_responses() -> Result<()> {
    exercise(true).await
}

#[tokio::test]
async fn heartbeat_retries_deferred_completion_while_another_turn_is_active() -> Result<()> {
    exercise(false).await
}
