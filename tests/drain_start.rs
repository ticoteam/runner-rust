//! A pending reservation can be abandoned. A pending start needs a decision.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::sse::{Event, Sse},
    routing::{get, post},
};
use futures_util::{Stream, StreamExt, stream};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, process::Command, sync::Notify, time::timeout};

#[derive(Default)]
struct Attempt {
    admission: Vec<String>,
    held: Option<Instant>,
    events: Vec<Value>,
    captures: Vec<Value>,
    completions: Vec<(Instant, Value)>,
}

#[derive(Default)]
struct Trace {
    claims: usize,
    primary: Attempt,
    peer: Attempt,
    notice: Option<Instant>,
    restart: Option<Instant>,
    decision: Option<Instant>,
}

#[derive(Default)]
struct Hub {
    renew_peer: bool,
    trace: Mutex<Trace>,
    both_pending: Notify,
    peer_returned: Notify,
    primary_done: Notify,
}

async fn claim(State(hub): State<Arc<Hub>>) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    trace.claims += 1;
    let id = match trace.claims {
        1 => "primary",
        2 => "peer",
        _ => return Json(json!({"attempt":null})),
    };
    Json(json!({"attempt":{
        "id":id,"bot":id,"lane":"main","conversation":{"id":id},
        "lease_seconds":60,"start_reservation_seconds":180,
        "message":{"id":id,"body":"Answer once","from_actor":"human:fixture"},
        "config":{"runtime":"claude","model":"synthetic","capture_stream":"on"}
    }}))
}

async fn capacity(
    State(hub): State<Arc<Hub>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let notice = stream::once(async move {
        hub.both_pending.notified().await;
        hub.trace.lock().unwrap().notice = Some(Instant::now());
        let event = Event::default()
            .event("runner")
            .data(r#"{"kind":"capacity"}"#);
        Ok::<_, Infallible>(event)
    });
    // Avoid waking the supervisor with a disconnect after the heartbeat.
    Sse::new(notice.chain(stream::pending()))
}

async fn heartbeat(State(hub): State<Arc<Hub>>) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    let restart = trace.notice.is_some();
    if restart {
        // A later heartbeat can acknowledge the same restart while the
        // original start decision is pending. Time the first request.
        trace.restart.get_or_insert_with(Instant::now);
    }
    Json(json!({"turns_at_once":2,"start_places":true,"restart":restart}))
}

type Reply = (StatusCode, Json<Value>);

fn wait_for_place() -> Reply {
    (
        StatusCode::CONFLICT,
        Json(json!({"error":{"code":"start_wait","detail":"No start place"}})),
    )
}

async fn attempt(
    State(hub): State<Arc<Hub>>,
    Path((id, operation)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Reply {
    let peer = id == "peer";
    let ok = |body| (StatusCode::OK, Json(body));
    {
        let mut trace = hub.trace.lock().unwrap();
        let turn = if peer {
            &mut trace.peer
        } else {
            &mut trace.primary
        };
        match operation.as_str() {
            "start-place" | "started" => {
                turn.admission.push(operation.clone());
                assert_ne!(body["harness_allocated"], true);
                if operation == "start-place" {
                    if !peer || (hub.renew_peer && turn.admission.len() == 1) {
                        return ok(json!({"reserved":true}));
                    }
                } else {
                    assert!(body["thread_id"].is_string());
                    if peer {
                        return wait_for_place();
                    }
                }
                turn.held = Some(Instant::now());
                if trace.primary.held.is_some() && trace.peer.held.is_some() {
                    hub.both_pending.notify_one();
                }
            }
            "events" => {
                for event in body["events"].as_array().unwrap() {
                    assert_eq!(event["seq"], turn.events.len() + 1);
                    turn.events.push(event.clone());
                }
                return ok(json!({"ack_seq":turn.events.len()}));
            }
            "capture" => {
                turn.captures.push(body);
                return ok(json!({}));
            }
            "complete" => {
                assert_eq!(body["last_seq"], turn.events.len());
                turn.completions.push((Instant::now(), body));
            }
            "renew" => return ok(json!({"lease_seconds":60})),
            "inputs" => return ok(json!({"messages":[]})),
            _ => return ok(json!({})),
        }
    }
    match operation.as_str() {
        "start-place" => std::future::pending().await,
        "started" => {
            // The peer's handback proves that the supervisor processed the
            // restart. Merely sending the heartbeat response would race it.
            hub.peer_returned.notified().await;
            hub.trace.lock().unwrap().decision = Some(Instant::now());
            if hub.renew_peer {
                wait_for_place()
            } else {
                ok(json!({"started":true}))
            }
        }
        _ => {
            // Keep the peer alive so its exit cannot wake the supervisor
            // and rescue a worker that missed the drain on start_wait.
            if peer {
                hub.peer_returned.notify_one();
                hub.primary_done.notified().await;
            } else {
                hub.primary_done.notify_one();
            }
            ok(json!({"accepted":true}))
        }
    }
}

impl Attempt {
    fn check(&self, id: &str, ran: bool, db: &Connection, flights: &[Value]) -> Result<Instant> {
        assert_eq!(self.completions.len(), 1, "{id}");
        let (received, body) = &self.completions[0];
        let (phase, ack, saved): (String, i64, String) = db.query_row(
            "SELECT phase,ack,completion FROM attempts WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(phase, "synced");
        assert_eq!(usize::try_from(ack)?, self.events.len());
        assert_eq!(serde_json::from_str::<Value>(&saved)?, *body);

        let mut rows = flights
            .iter()
            .filter(|row| row["kind"] == "runner.turn" && row["attempt"] == id);
        let row = rows.next().context("missing turn record")?;
        assert!(rows.next().is_none());
        assert_eq!(row["settled"], true);
        let phases = &row["phases"];
        assert!(phases["start_asked"].is_u64());
        for phase in [
            "acknowledged",
            "claude_spawned",
            "harness_spawned",
            "claude_init",
        ] {
            assert_eq!(phases[phase].is_u64(), ran, "{id} {phase}");
        }
        if ran {
            assert_eq!(body["outcome"], "completed");
            assert_eq!(body["text"], "Synthetic reply");
            assert!(body["yielded"].is_null());
            let planned = self
                .events
                .iter()
                .any(|e| e["payload"]["planned_drain"] == true);
            assert!(!planned);
            assert_eq!(self.captures.len(), 1);
            let capture = &self.captures[0];
            assert_eq!(capture["provider"], "claude");
            assert_eq!(capture["truncated"], false);
            let frames = capture["frames"]
                .as_str()
                .context("missing frames")?
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(frames.iter().filter(|f| f["dir"] == "start").count(), 1);
            let prompts = frames
                .iter()
                .filter(|f| f["dir"] == "out" && f["frame"]["type"] == "user");
            assert_eq!(prompts.count(), 1);
        } else {
            assert!(self.captures.is_empty());
            assert_eq!(body["outcome"], "interrupted");
            assert_eq!(body["text"], "");
            assert_eq!(body["yielded"], true);
            assert_eq!(self.events.len(), 1);
            assert_eq!(self.events[0]["kind"], "status");
            assert_eq!(self.events[0]["payload"]["planned_drain"], true);
            assert!(self.events[0]["payload"]["yielded"].is_string());
        }
        Ok(*received)
    }
}

async fn run(renew_peer: bool) -> Result<Value> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"synthetic":true,"capacity":2,"url":url}).to_string(),
    )?;
    let hub = Arc::new(Hub {
        renew_peer,
        ..Default::default()
    });
    let app = Router::new()
        .route("/api/v2/runners/me/events", get(capacity))
        .route("/api/v2/runners/heartbeat", post(heartbeat))
        .route("/api/v2/jobs/claim", post(claim))
        .route("/api/v2/attempts/{id}/{operation}", post(attempt))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"runner_drain":true,"planned_drain":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(14),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .env("TICO_FLIGHT_RECORDER", "1")
            .current_dir(root.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(config)
            .arg("run")
            .output(),
    )
    .await;
    server.abort();
    let trace = std::mem::take(&mut *hub.trace.lock().unwrap());
    ensure!(
        result.is_ok(),
        "renewed={renew_peer}, primary={:?}, peer={:?}, restart={}, decision={}",
        trace.primary.admission,
        trace.peer.admission,
        trace.restart.is_some(),
        trace.decision.is_some()
    );
    let output = result??;
    ensure!(
        output.status.success(),
        "runner failed, renewed={renew_peer}"
    );
    assert_eq!(trace.primary.admission, ["start-place", "started"]);
    if renew_peer {
        assert_eq!(
            trace.peer.admission,
            ["start-place", "started", "start-place"]
        );
    } else {
        assert_eq!(trace.peer.admission, ["start-place"]);
    }
    let state = root.path().join("runner-state");
    let db = Connection::open_with_flags(
        state.join("runner.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let flights = fs::read_to_string(state.join("flight.ndjson"))?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let primary = trace.primary.check("primary", !renew_peer, &db, &flights)?;
    let peer = trace.peer.check("peer", false, &db, &flights)?;
    let place = trace.peer.held.context("missing pending reservation")?;
    let start = trace.primary.held.context("missing pending start")?;
    let notice = trace.notice.context("missing capacity notice")?;
    let restart = trace.restart.context("missing restart")?;
    let decision = trace.decision.context("missing start decision")?;
    assert!([start.max(place), notice, restart, peer, decision, primary].is_sorted());
    assert!(peer - place < Duration::from_secs(10));
    assert!(peer - restart < Duration::from_secs(5));
    assert!(primary - start < Duration::from_secs(10));
    Ok(json!({
        "primary_status":if renew_peer {409} else {200},
        "peer_place":if renew_peer {"renewed"} else {"initial"},
        "notice_to_restart_us":(restart - notice).as_micros(),
        "restart_to_peer_complete_us":(peer - restart).as_micros(),
        "place_to_peer_complete_us":(peer - place).as_micros(),
        "started_to_decision_us":(decision - start).as_micros(),
        "decision_to_primary_complete_us":(primary - decision).as_micros()
    }))
}

#[tokio::test]
async fn restart_returns_pending_places_but_waits_for_the_start_decision() -> Result<()> {
    let observations = [run(false).await?, run(true).await?];
    if let Some(path) = std::env::var_os("DRAIN_START_METRICS") {
        fs::write(path, serde_json::to_vec_pretty(&observations)?)?;
    }
    Ok(())
}
