//! Drive the supervisor through a synthetic configuration and a loopback hub.
//! A renewal advances a legacy wait. A reported wait advances a managed one.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    response::sse::{Event, Sse},
    routing::{get, post},
};
use futures_util::{FutureExt, Stream, stream};
use runner_rust::{
    admission::Slots,
    perf::MemoryReading,
    placement::Start,
    state::{self, Config},
    turn::{Control, Engine},
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{Notify, watch},
    time::timeout,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Legacy,
    Stop,
    Managed,
}

#[derive(Default)]
struct Trace {
    claimed: bool,
    sample: usize,
    applied: usize,
    renewals: usize,
    places: Vec<Value>,
    starts: Vec<usize>,
    captures: usize,
    events: Vec<Value>,
    results: Vec<Value>,
}

struct Hub {
    mode: Mode,
    config: PathBuf,
    readings: Vec<Value>,
    changed: Notify,
    sampled: Notify,
    trace: Mutex<Trace>,
}

impl Hub {
    fn advance(&self, trace: &mut Trace) {
        if let Some(next) = self.readings.get(trace.sample + 1) {
            let mut config: Value = state::read(&self.config).unwrap();
            config["integrations"]["memory"] = next.clone();
            state::write(&self.config, &config).unwrap();
            trace.sample += 1;
            self.changed.notify_one();
        }
    }
}

async fn changes(
    State(hub): State<Arc<Hub>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    Sse::new(stream::unfold(hub, |hub| async move {
        hub.changed.notified().await;
        let event = Event::default()
            .event("runner")
            .data(r#"{"kind":"capacity"}"#);
        Some((Ok(event), hub))
    }))
}

async fn heartbeat(State(hub): State<Arc<Hub>>) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    if trace.applied != trace.sample {
        trace.applied = trace.sample;
        hub.sampled.notify_one();
    }
    Json(json!({"turns_at_once":1,"start_places":hub.mode == Mode::Managed}))
}

async fn claim(State(hub): State<Arc<Hub>>) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    if trace.claimed {
        return Json(json!({"attempt":null}));
    }
    trace.claimed = true;
    let mut turn = json!({
        "id":"turn","bot":"fixture","conversation":{"id":"demo"},"lease_seconds":4,
        "message":{"id":"m","body":"reply","from_actor":"human:fixture"},
        "config":{"runtime":"claude","model":"synthetic","capture_stream":"on"}
    });
    if hub.mode == Mode::Managed {
        turn["start_reservation_seconds"] = json!(180);
        turn["start_reserved"] = json!(true);
    }
    Json(json!({"attempt":turn}))
}

async fn attempt(
    State(hub): State<Arc<Hub>>,
    Path(op): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    if op == "start-place" {
        let waiting = body.get("waiting").is_some();
        {
            let mut trace = hub.trace.lock().unwrap();
            trace.places.push(body);
            if waiting {
                assert!(trace.sample + 1 < hub.readings.len(), "unexpected hold");
                hub.advance(&mut trace);
            }
        }
        if waiting {
            // The supervisor samples before posting its heartbeat. Finish the
            // wait response only after the new reading has reached the worker.
            hub.sampled.notified().await;
        }
        return Json(json!({"reserved":!waiting}));
    }
    let mut trace = hub.trace.lock().unwrap();
    Json(match op.as_str() {
        "renew" => {
            trace.renewals += 1;
            match hub.mode {
                Mode::Stop => return Json(json!({"stop":true,"stop_reason":"paused"})),
                Mode::Legacy => hub.advance(&mut trace),
                Mode::Managed => (),
            }
            json!({"lease_seconds":4})
        }
        "started" => {
            let sample = trace.sample;
            trace.starts.push(sample);
            json!({"started":true})
        }
        "events" => {
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], trace.events.len() + 1);
                trace.events.push(event.clone());
            }
            json!({"ack_seq":trace.events.len()})
        }
        "inputs" => json!({"messages":[]}),
        "capture" => {
            trace.captures += 1;
            json!({})
        }
        "complete" => {
            trace.results.push(body);
            json!({"accepted":true})
        }
        _ => panic!("unexpected operation {op}"),
    })
}

async fn run(mode: Mode, readings: Vec<Value>) -> Result<Trace> {
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = dir.path().join("runner.json");
    state::write(
        &config,
        &json!({"synthetic":true,"url":url,"capacity":1,"integrations":{"memory":readings[0]}}),
    )?;
    let hub = Arc::new(Hub {
        mode,
        config,
        readings,
        changed: Notify::new(),
        sampled: Notify::new(),
        trace: Mutex::default(),
    });
    let app = Router::new()
        .route("/api/v2/runners/me/events", get(changes))
        .route("/api/v2/runners/heartbeat", post(heartbeat))
        .route("/api/v2/jobs/claim", post(claim))
        .route("/api/v2/attempts/turn/{op}", post(attempt))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(15),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(dir.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(&hub.config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    let trace = std::mem::take(&mut *hub.trace.lock().unwrap());
    ensure!(
        result.is_ok(),
        "{mode:?} timeout after {} renewals and {} changes",
        trace.renewals,
        trace.applied
    );
    ensure!(result??.status.success(), "{mode:?} failed");
    assert_eq!(trace.applied, hub.readings.len() - 1);
    assert_eq!(trace.results.len(), 1);
    let result = &trace.results[0];
    assert_eq!(result["last_seq"], trace.events.len());
    if mode != Mode::Managed {
        assert!(trace.places.is_empty());
    }
    if mode == Mode::Stop {
        assert!(trace.starts.is_empty());
        assert!(trace.events.is_empty());
        assert_eq!(trace.captures, 0);
        assert_eq!(result["outcome"], "interrupted");
        assert_eq!(result["text"], "paused");
    } else {
        assert_eq!(trace.starts, [hub.readings.len() - 1]);
        assert_eq!(trace.captures, 1);
        assert_eq!(result["outcome"], "completed");
        assert_eq!(result["text"], "Synthetic reply");
    }
    Ok(trace)
}

fn linux(memory: f64) -> Value {
    json!({"platform":"linux","mem_pct":memory})
}

#[tokio::test]
async fn legacy_renews_through_the_hold_and_recovers_without_a_grant() -> Result<()> {
    let readings = vec![linux(85.), linux(80.), linux(79.9)];
    let trace = run(Mode::Legacy, readings).await?;
    assert!(trace.renewals >= 2);
    Ok(())
}

#[tokio::test]
async fn legacy_stop_interrupts_a_held_claim_without_starting() -> Result<()> {
    let trace = run(Mode::Stop, vec![linux(98.)]).await?;
    assert!(trace.renewals >= 1);
    Ok(())
}

#[tokio::test]
async fn legacy_missing_reading_allows_a_held_claim_to_start() -> Result<()> {
    run(Mode::Legacy, vec![linux(98.), json!({"platform":"linux"})]).await?;
    Ok(())
}

#[tokio::test]
async fn recovery_replaces_the_original_reservation_after_two_memory_waits() -> Result<()> {
    let trace = run(Mode::Managed, vec![linux(98.), linux(82.), linux(79.)]).await?;
    assert_eq!(
        trace.places,
        [
            json!({"waiting":"computer busy: memory 98%"}),
            json!({"waiting":"computer busy: memory 82%"}),
            json!({})
        ]
    );
    assert!(trace.renewals >= 1);
    Ok(())
}

#[tokio::test]
async fn psi_waits_report_memory_and_clear_below_five() -> Result<()> {
    let readings = [12, 7, 4].map(|psi| json!({"platform":"linux","mem_pct":70,"psi_some10":psi}));
    let trace = run(Mode::Managed, readings.into()).await?;
    let waiting = json!({"waiting":"computer busy: memory 70%"});
    assert_eq!(trace.places, [waiting.clone(), waiting, json!({})]);
    Ok(())
}

#[tokio::test]
async fn macos_bypasses_both_linux_holds_before_reacquiring() -> Result<()> {
    let readings = vec![
        json!({"platform":"linux","mem_pct":98,"psi_some10":12}),
        json!({"platform":"darwin","mem_pct":98,"psi_some10":25}),
    ];
    let trace = run(Mode::Managed, readings).await?;
    assert_eq!(
        trace.places,
        [json!({"waiting":"computer busy: memory 98%"}), json!({})]
    );
    Ok(())
}

#[tokio::test]
async fn reporting_a_hold_returns_only_the_unallocated_permit() -> Result<()> {
    async fn stop(State(slots): State<Slots>, Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(body, json!({"waiting":"computer busy: memory 98%"}));
        // The hub has not answered yet. Exactly one of two places is free.
        let _spare = slots.acquire(false).now_or_never().unwrap();
        assert!(slots.acquire(false).now_or_never().is_none());
        Json(json!({"reserved":false,"stop":true}))
    }

    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let path = dir.path().join("runner.json");
    state::write(&path, &json!({"synthetic":true,"url":url,"capacity":2}))?;
    let engine = Engine::new(&Config::open(&path)?)?;
    let app = Router::new()
        .route("/api/v2/attempts/waiter/start-place", post(stop))
        .with_state(engine.slots.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_signal, mut control) = watch::channel(Control::Run);
    let turn = json!({"start_reserved":true,"message":{"from_actor":"human:fixture"}});
    let mut peer = Start::new(&turn, true);
    let mut waiter = Start::new(&turn, true);
    assert!(peer.acquire(&engine, "peer", &mut control).await?);
    peer.allocated();
    assert!(waiter.acquire(&engine, "waiter", &mut control).await?);
    assert!(engine.slots.acquire(false).now_or_never().is_none());
    engine.pressure.sample(MemoryReading {
        mem_pct: Some(98.),
        psi_some10: None,
    });
    let result = timeout(
        Duration::from_secs(5),
        waiter.acquire(&engine, "waiter", &mut control),
    )
    .await;
    server.abort();
    assert!(!result??);
    assert!(peer.acquire(&engine, "peer", &mut control).await?);
    Ok(())
}
