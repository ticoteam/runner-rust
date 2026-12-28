//! Change admission on a live runner. Holding completion receipts keeps
//! the observed concurrency independent of provider and machine speed.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{Notify, Semaphore},
    time::{sleep, timeout},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    InitiallyPaused,
    Serial,
    Pause,
    PausedAfterFinish,
    Restored,
    Drain,
    Finish,
}

#[derive(Default)]
struct Record {
    stage: Stage,
    beats: Vec<(Stage, Value)>,
    restart: Option<String>,
    claims: Vec<Stage>,
    starts: Vec<String>,
    results: Vec<(String, Value)>,
}

struct Hub {
    modern: bool,
    record: Mutex<Record>,
    changed: Notify,
    hint: Notify,
    receipts: Semaphore,
}

impl Hub {
    async fn wait(&self, label: &str, ready: impl Fn(&Record) -> bool) -> Result<()> {
        timeout(Duration::from_secs(8), async {
            while !ready(&self.record.lock().unwrap()) {
                self.changed.notified().await;
            }
        })
        .await
        .context(format!("waiting for {label}"))
    }

    // A heartbeat reaching the hub alone cannot prove its reply was applied.
    async fn repeat_pause(&self, stage: Stage) -> Result<()> {
        self.hint.notify_one();
        self.wait("a second heartbeat while paused", |r| {
            r.beats.iter().filter(|(s, _)| *s == stage).count() >= 2
        })
        .await
    }

    async fn advance(&self, stage: Stage) -> Result<()> {
        self.record.lock().unwrap().stage = stage;
        self.hint.notify_one();
        self.wait("heartbeat", |r| r.beats.iter().any(|(s, _)| *s == stage))
            .await
    }
}

async fn stream(State(hub): State<Arc<Hub>>) -> Response {
    let frames = futures_util::stream::unfold(hub, |hub| async move {
        hub.hint.notified().await;
        let frame = "event: runner\ndata: {\"kind\":\"capacity\"}\n\n";
        Some((Ok::<_, Infallible>(frame), hub))
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(frames),
    )
        .into_response()
}

async fn respond(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let parts: Vec<_> = path.split('/').collect();
    if let ["attempts", id, "complete"] = parts.as_slice() {
        hub.record
            .lock()
            .unwrap()
            .results
            .push((id.to_string(), body));
        hub.changed.notify_one();
        hub.receipts.acquire().await.unwrap().forget();
        return Json(json!({"accepted":true}));
    }
    let mut r = hub.record.lock().unwrap();
    let stage = r.stage;
    let answer = match parts.as_slice() {
        ["runners", "heartbeat"] => {
            r.beats.push((stage, body["capacity"].clone()));
            match stage {
                Stage::Serial => json!({"turns_at_once":1}),
                Stage::InitiallyPaused | Stage::Pause | Stage::PausedAfterFinish => {
                    json!({"turns_at_once":0})
                }
                Stage::Restored => json!({}),
                Stage::Finish => {
                    assert!(r.restart.is_some());
                    assert_eq!(body["restart"]["since"].as_str(), r.restart.as_deref());
                    json!({"turns_at_once":0})
                }
                Stage::Drain => {
                    if let Some(since) = body["restart"]["since"].as_str() {
                        chrono::DateTime::parse_from_rfc3339(since).unwrap();
                        let stamp = r.restart.get_or_insert_with(|| since.to_owned());
                        assert_eq!(stamp.as_str(), since);
                        json!({})
                    } else {
                        assert!(r.restart.is_none());
                        json!({"restart":true})
                    }
                }
            }
        }
        ["jobs", "claim"] => {
            let offered = r.beats.last().expect("heartbeat before admission").0;
            r.claims.push(offered);
            let i = r.claims.len();
            if i > 4 + usize::from(!hub.modern) {
                json!({"attempt":null})
            } else {
                let id = format!("test-{i}");
                json!({"attempt":{"id":id,"bot":id,"lane":"main","lease_seconds":60,
                    "conversation":{"id":id},
                    "message":{"id":id,"from_actor":"human:test","body":"reply"},
                    "config":{"runtime":"codex","model":"synthetic","synthetic_case":"ok"}}})
            }
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", id, "started"] => {
            r.starts.push(id.to_string());
            json!({"started":true})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "events"] => {
            json!({"ack_seq":body["events"].as_array().unwrap().last().unwrap()["seq"]})
        }
        _ => json!({}),
    };
    hub.changed.notify_one();
    Json(answer)
}

#[tokio::test]
async fn a_missing_turn_limit_reopens_all_machine_places_after_a_pause() -> Result<()> {
    capacity(true).await
}

#[tokio::test]
async fn an_old_hub_can_offer_another_turn_during_a_busy_restart() -> Result<()> {
    capacity(false).await
}

async fn capacity(modern: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let hub = Arc::new(Hub {
        modern,
        record: Mutex::default(),
        changed: Notify::new(),
        hint: Notify::new(),
        receipts: Semaphore::new(0),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/api/v2/{*path}", post(respond))
        .route("/api/v2/config", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/desired",
            get(move || async move { Json(json!({"features":{"runner_drain":modern}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(stream))
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"url":url,"synthetic":true,"capacity":3}).to_string(),
    )?;
    let mut runner = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .arg("--config")
        .arg(config)
        .arg("run")
        .kill_on_drop(true)
        .spawn()?;
    // Start empty, so even a one-place admission bug cannot hide behind a
    // turn whose completion the supervisor has yet to collect.
    hub.wait("initial pause", |r| !r.beats.is_empty()).await?;
    hub.repeat_pause(Stage::InitiallyPaused).await?;
    assert!(hub.record.lock().unwrap().claims.is_empty());

    hub.advance(Stage::Serial).await?;
    hub.wait("first result", |r| !r.results.is_empty()).await?;
    hub.advance(Stage::Pause).await?;
    hub.receipts.add_permits(1);
    let done = root.path().join("runner-state/done/test-1.json");
    timeout(Duration::from_secs(5), async {
        while !done.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("settling the in-flight turn during pause")?;
    hub.advance(Stage::PausedAfterFinish).await?;
    hub.repeat_pause(Stage::PausedAfterFinish).await?;
    assert_eq!(hub.record.lock().unwrap().claims, [Stage::Serial]);

    hub.advance(Stage::Restored).await?;
    hub.wait("three concurrent results", |r| r.results.len() >= 4)
        .await?;
    hub.advance(Stage::Drain).await?;
    hub.wait("restart acknowledgement", |r| r.restart.is_some())
        .await?;
    // One completion opens a machine place while two turns are still held.
    // Only a hub without immediate drain can fill that place.
    if modern {
        hub.receipts.add_permits(3);
    } else {
        hub.receipts.add_permits(1);
        hub.wait("another result before the old-hub window closes", |r| {
            r.results.len() == 5
        })
        .await?;
        hub.advance(Stage::Finish).await?;
        hub.receipts.add_permits(3);
    }
    let exit = timeout(Duration::from_secs(10), runner.wait()).await??;
    server.abort();
    ensure!(exit.success());
    let record = hub.record.lock().unwrap();
    let mut expected = vec![
        Stage::Serial,
        Stage::Restored,
        Stage::Restored,
        Stage::Restored,
    ];
    if !modern {
        expected.push(Stage::Drain);
    }
    assert_eq!(record.claims, expected);
    assert!(record.beats.iter().all(|(_, capacity)| capacity == 3));
    assert_eq!(record.starts.len(), expected.len());
    assert_eq!(record.results.len(), expected.len());
    for i in 1..=expected.len() {
        let id = format!("test-{i}");
        assert!(record.starts.contains(&id));
        assert!(
            record
                .results
                .iter()
                .any(|(key, result)| key == &id && result["outcome"] == "completed")
        );
    }
    Ok(())
}
