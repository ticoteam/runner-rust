//! The Linux Pi executable fixture runs through the real launch path. Only
//! the loopback hub changes memory readings, at specific request boundaries.
#![cfg(target_os = "linux")]

use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use futures_util::FutureExt;
use runner_rust::{
    admission::Slots,
    perf::MemoryReading,
    placement::Pressure,
    state::{self, Config},
    turn::{Control, Engine},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};

#[derive(Clone, Copy, PartialEq)]
enum Rise {
    Grant,
    ColdStart,
    Replacement,
    Allocated,
    Retry,
}

#[derive(Default)]
struct Trace {
    places: Vec<Value>,
    starts: Vec<Value>,
    keys: Vec<String>,
    activated: usize,
    held: Vec<u8>,
    complete: Value,
}

#[derive(Clone)]
struct Hub {
    rise: Rise,
    pressure: Arc<Pressure>,
    slots: Slots,
    trace: Arc<Mutex<Trace>>,
}

impl Hub {
    fn sample(&self, percent: f64) {
        self.pressure.sample(MemoryReading {
            mem_pct: Some(percent),
            psi_some10: None,
        });
    }
}

async fn activate(State(hub): State<Hub>) -> Json<Value> {
    hub.trace.lock().unwrap().activated += 1;
    hub.sample(98.);
    Json(json!({"subscription_activated":true,
        "subscriptions":[{"runtime":"pi","id":"demo","revision":1}]}))
}

async fn reply(
    State(hub): State<Hub>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut trace = hub.trace.lock().unwrap();
    let response = match path.as_str() {
        "start-place" => {
            trace.places.push(body.clone());
            if hub.rise == Rise::Retry && trace.places.len() == 2 {
                return (
                    StatusCode::OK,
                    Json(json!({"reserved":false,"waiting":"computer busy: memory"})),
                );
            }
            if hub.rise == Rise::Grant {
                hub.sample(98.);
                if body.get("waiting").is_some() {
                    assert!(hub.slots.acquire(false).now_or_never().is_some());
                    return (StatusCode::OK, Json(json!({"reserved":false,"stop":true})));
                }
            }
            json!({"reserved":true})
        }
        "started" => {
            trace.starts.push(body);
            let key = headers["idempotency-key"].to_str().unwrap();
            trace.keys.push(key.to_owned());
            if hub.rise == Rise::ColdStart {
                hub.sample(98.);
            }
            if matches!(hub.rise, Rise::Allocated | Rise::Retry) {
                assert!(hub.slots.acquire(false).now_or_never().is_none());
                hub.sample(98.);
            }
            if hub.rise == Rise::Retry && trace.starts.len() == 1 {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"error":{"code":"start_wait"}})),
                );
            }
            json!({"started":true})
        }
        "renew" => {
            if matches!(hub.rise, Rise::ColdStart | Rise::Replacement)
                && let Some(percent) = hub.pressure.waiting()
            {
                assert!(hub.slots.acquire(false).now_or_never().is_none());
                trace.held.push(percent);
                if hub.rise == Rise::ColdStart {
                    return (
                        StatusCode::OK,
                        Json(json!({"lease_seconds":60,"stop":true,"stop_reason":"paused"})),
                    );
                }
                hub.sample(if percent == 98 { 82. } else { 79. });
            }
            json!({"lease_seconds":2})
        }
        "events" => json!({"ack_seq":body["events"].as_array().unwrap().last().unwrap()["seq"]}),
        "inputs" => json!({"messages":[]}),
        "complete" => {
            if matches!(hub.rise, Rise::Allocated | Rise::Retry) {
                assert_eq!(hub.pressure.waiting(), Some(98));
                assert!(hub.slots.acquire(false).now_or_never().is_none());
            }
            trace.complete = body;
            json!({"accepted":true})
        }
        _ => panic!("unexpected endpoint {path}"),
    };
    (StatusCode::OK, Json(response))
}

async fn run(rise: Rise, fallback: bool) -> Result<Trace> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("runner.json");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let mut accounts = json!({});
    let mut attempt = json!({"id":"turn","bot":"demo","start_reservation_seconds":180,
        "lease_seconds":2,"conversation":{"id":"room"},
        "message":{"id":"m","from_actor":"human:demo","body":"reply"},
        "config":{"runtime":"pi","model":"synthetic"}});
    if fallback {
        attempt["config"] = json!({"runtime":"claude","model":"synthetic",
            "synthetic_case":"missing-child","fallback":{"harness":"pi","model":"synthetic"}});
    }
    if matches!(rise, Rise::Allocated | Rise::Retry) && fallback {
        accounts["disabled"] = json!(["claude"]);
    } else if matches!(rise, Rise::Grant | Rise::ColdStart | Rise::Replacement) {
        attempt["subscriptions"] = json!([{
            "runtime":"pi","id":"demo","revision":1,"activate":true
        }]);
        accounts["subscriptions"] = json!([{
            "runtime":"pi","id":"demo","revision":1,"active":true
        }]);
    }
    state::write(
        &path,
        &json!({"synthetic":true,"url":url,"capacity":1,
            "integrations":{"python_pi_fixture":true,"accounts":accounts}}),
    )?;
    let engine = Engine::new(&Config::open(&path)?)?;
    let trace = Arc::new(Mutex::new(Trace::default()));
    let app = Router::new()
        .route("/api/v2/attempts/turn/{path}", post(reply))
        .route("/api/v2/credential-runtime", get(activate))
        .with_state(Hub {
            rise,
            pressure: engine.pressure.clone(),
            slots: engine.slots.clone(),
            trace: trace.clone(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let signal = watch::Sender::new(Control::Run);
    let turn = engine.run(attempt, signal, Arc::default(), true);
    let result = timeout(Duration::from_secs(10), turn).await;
    server.abort();
    result??;
    assert!(engine.slots.acquire(false).now_or_never().is_some());
    Ok(std::mem::take(&mut *trace.lock().unwrap()))
}

#[tokio::test]
async fn pressure_during_grant_releases_the_slot_and_honors_stop() -> Result<()> {
    let trace = run(Rise::Grant, false).await?;
    assert_eq!(
        trace.places,
        [json!({}), json!({"waiting":"computer busy: memory 98%"})]
    );
    assert!(trace.starts.is_empty());
    assert_eq!(trace.activated, 0);
    assert_eq!(trace.complete["outcome"], "interrupted");
    Ok(())
}

#[tokio::test]
async fn stop_during_acknowledged_cold_start_prevents_a_spawn() -> Result<()> {
    let trace = run(Rise::ColdStart, true).await?;
    assert_eq!(trace.places, [json!({})]);
    assert_eq!(trace.starts.len(), 1);
    assert!(trace.starts[0].get("harness_allocated").is_none());
    assert_eq!(trace.held, [98]);
    assert_eq!(trace.activated, 0);
    assert_eq!(trace.complete["outcome"], "interrupted");
    assert_eq!(trace.complete["text"], "paused");
    Ok(())
}

#[tokio::test]
async fn acknowledged_fallback_keeps_its_slot_and_waits_locally() -> Result<()> {
    let trace = run(Rise::Replacement, true).await?;
    assert_eq!(trace.places, [json!({})]);
    assert_eq!(trace.starts.len(), 1);
    assert!(trace.starts[0].get("harness_allocated").is_none());
    assert_eq!(trace.activated, 1);
    assert_eq!(trace.held, [98, 82]);
    assert_eq!(trace.complete["outcome"], "completed");
    assert_eq!(trace.complete["fallback"], "pi");
    assert_eq!(trace.complete["text"], "Synthetic reply");
    Ok(())
}

#[tokio::test]
async fn allocated_primary_and_fallback_keep_their_permit_through_completion() -> Result<()> {
    for fallback in [false, true] {
        let trace = run(Rise::Allocated, fallback).await?;
        assert_eq!(trace.places, [json!({})]);
        assert_eq!(trace.starts.len(), 1);
        assert_eq!(trace.starts[0]["harness_allocated"], true);
        assert_eq!(trace.complete["outcome"], "completed");
        assert_eq!(trace.complete["text"], "Synthetic reply");
        assert_eq!(trace.complete["fallback"] == "pi", fallback);
    }
    Ok(())
}

#[tokio::test]
async fn allocated_primary_and_fallback_retry_without_a_memory_wait() -> Result<()> {
    for fallback in [false, true] {
        let trace = run(Rise::Retry, fallback).await?;
        let allocated = json!({"harness_allocated":true});
        assert_eq!(trace.places, [json!({}), allocated.clone(), allocated]);
        assert_eq!(trace.keys, ["started:turn", "started:turn:1"]);
        assert_eq!(trace.starts.len(), 2);
        assert_eq!(trace.starts[0], trace.starts[1]);
        assert_eq!(trace.starts[0]["harness_allocated"], true);
        assert_eq!(trace.complete["outcome"], "completed");
        assert_eq!(trace.complete["text"], "Synthetic reply");
        assert_eq!(trace.complete["fallback"] == "pi", fallback);
    }
    Ok(())
}
