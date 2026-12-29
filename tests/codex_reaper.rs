//! Runs the shipped command and its own synthetic Codex child against a
//! loopback hub. A fixture setting makes the wait for that child late or
//! unconfirmed. Nothing here signals or inspects a process.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, process::Command, time::timeout};

const LIMIT: Duration = Duration::from_secs(6);

#[derive(Default)]
struct Hub {
    database: Option<PathBuf>,
    slots: Vec<rusqlite::Result<String>>,
    offer: Option<Value>,
    next: Option<Value>,
    second_started: Option<Instant>,
    second_result: Option<Value>,
    second_events: Vec<Value>,
    started: Option<Instant>,
    events: Vec<Value>,
    /// The result, how long after the start it came, and the events by then.
    done: Vec<(Value, Duration, usize)>,
}

impl Hub {
    /// Observe the reservation while completion is still unacknowledged.
    /// A later query can miss a binding released by settlement.
    fn observe_slot(&mut self, attempt: &str) {
        let Some(path) = &self.database else { return };
        let slot =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|db| {
                db.busy_timeout(Duration::from_millis(100))?;
                db.query_row(
                    "SELECT slot FROM bindings WHERE owner=?1 AND side=0",
                    [attempt],
                    |row| row.get::<_, String>(0),
                )
            });
        self.slots.push(slot);
    }

    fn check_slots(&self, same: bool) {
        let [first, second] = self.slots.as_slice() else {
            panic!("expected two attempts to reach completion");
        };
        let first = first.as_ref().expect("primary binding for attempt one");
        let second = second.as_ref().expect("primary binding for attempt two");
        assert_eq!(
            first == second,
            same,
            "unexpected conversation slot selection"
        );
    }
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
        "attempts/two/started" => {
            hub.second_started.get_or_insert_with(Instant::now);
            json!({"started":true})
        }
        "attempts/two/events" => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], hub.second_events.len() + 1);
                hub.second_events.push(row.clone());
            }
            json!({"ack_seq":hub.second_events.len()})
        }
        "attempts/two/complete" => {
            hub.observe_slot("two");
            assert!(hub.second_result.replace(body).is_none());
            json!({"accepted":true})
        }
        "attempts/one/start-place" | "attempts/two/start-place" => json!({"reserved":true}),
        "attempts/one/renew" | "attempts/two/renew" => json!({"lease_seconds":60}),
        "attempts/one/inputs" | "attempts/two/inputs" => json!({"messages":[]}),
        "attempts/one/events" => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], hub.events.len() + 1);
                hub.events.push(row.clone());
            }
            json!({"ack_seq":hub.events.len()})
        }
        "attempts/one/complete" => {
            let after = hub.started.unwrap().elapsed();
            hub.observe_slot("one");
            let events = hub.events.len();
            hub.done.push((body, after, events));
            hub.offer = hub.next.take();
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

fn consecutive() -> Shared {
    // The fixture case selects the provider and belongs to the binding.
    // Vary the message alone so both attempts use the same writer lane.
    let mut first = offer("one", "reaper-sequence");
    let mut second = offer("two", "reaper-sequence");
    // Without a task id, task sessions partition by conversation id. The
    // default for ops instead groups public conversations by bot.
    for attempt in [&mut first, &mut second] {
        attempt["config"]["session"] = json!("task");
    }
    first["message"]["body"] = json!("Exit before replying");
    Arc::new(Mutex::new(Hub {
        offer: Some(first),
        next: Some(second),
        ..Hub::default()
    }))
}

fn offer(id: &str, case: &str) -> Value {
    json!({
        "id":id,"bot":"ops","lane":"main","lease_seconds":60,
        "conversation":{"id":"demo"},
        "message":{"id":id,"from_actor":"human:test","body":"reply"},
        "config":{"runtime":"codex","model":"synthetic","synthetic_case":case}
    })
}

async fn launch(hub: &Shared, control: &str) -> Result<()> {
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
    {
        let mut data = hub.lock().unwrap();
        if data.next.is_some() {
            data.database = Some(root.path().join("runner-state/continuity.sqlite"));
        }
    }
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

    Ok(())
}

async fn turn(case: &str, control: &str) -> Result<Outcome> {
    let hub = Shared::default();
    hub.lock().unwrap().offer = Some(offer("one", case));
    launch(&hub, control).await?;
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

/// The second claim cannot arrive until completion of the first. The pending
/// control confirms one second after the diagnostic deadline. A slow worker
/// can lengthen the interval, so only assert the lower bound.
#[tokio::test]
async fn the_next_writer_waits_past_the_cleanup_diagnostic() -> Result<()> {
    let hub = consecutive();
    launch(&hub, "pending").await?;
    let state = hub.lock().unwrap();
    state.check_slots(true);
    assert_eq!(state.done.len(), 1);
    assert_eq!(state.done[0].0["outcome"], "failed");
    assert!(state.events.iter().any(|row| {
        row["payload"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Timed out waiting for the Codex app-server"))
    }));
    let elapsed = state
        .second_started
        .expect("next turn did not start")
        .duration_since(state.started.unwrap());
    assert!(
        elapsed >= LIMIT + Duration::from_secs(1),
        "started after {elapsed:?}"
    );
    assert_eq!(
        state.second_result.as_ref().unwrap()["outcome"],
        "completed"
    );
    Ok(())
}

#[tokio::test]
async fn an_unconfirmed_exit_refuses_the_next_writer() -> Result<()> {
    let hub = consecutive();
    launch(&hub, "interrupted").await?;
    let state = hub.lock().unwrap();
    state.check_slots(true);
    assert_eq!(state.done.len(), 1);
    assert_eq!(state.done[0].0["outcome"], "failed");
    assert!(state.second_started.is_none());
    assert_eq!(
        state.second_result.as_ref().unwrap()["outcome"],
        "interrupted"
    );
    assert!(
        state
            .second_events
            .iter()
            .any(|row| row["kind"] == "diagnostic"
                && row["payload"]["text"]
                    == "Previous provider exit unconfirmed. No replacement started.")
    );
    Ok(())
}

#[tokio::test]
async fn a_shared_bot_session_blocks_a_writer_from_another_conversation() -> Result<()> {
    let hub = consecutive();
    {
        let mut state = hub.lock().unwrap();
        state.offer.as_mut().unwrap()["config"]["session"] = Value::Null;
        let second = state.next.as_mut().unwrap();
        second["config"]["session"] = Value::Null;
        second["conversation"]["id"] = json!("elsewhere");
    }
    launch(&hub, "interrupted").await?;
    let state = hub.lock().unwrap();
    state.check_slots(true);
    assert!(state.second_started.is_none());
    assert_eq!(
        state.second_result.as_ref().unwrap()["outcome"],
        "interrupted"
    );
    Ok(())
}

#[tokio::test]
async fn an_unconfirmed_exit_does_not_block_a_different_conversation() -> Result<()> {
    let hub = consecutive();
    hub.lock().unwrap().next.as_mut().unwrap()["conversation"]["id"] = json!("elsewhere");
    launch(&hub, "interrupted").await?;
    let state = hub.lock().unwrap();
    state.check_slots(false);
    assert_eq!(state.done.len(), 1);
    assert_eq!(state.done[0].0["outcome"], "failed");
    assert!(state.second_started.is_some());
    assert_eq!(
        state.second_result.as_ref().unwrap()["outcome"],
        "completed"
    );
    Ok(())
}
