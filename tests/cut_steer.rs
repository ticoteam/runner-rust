//! Interrupt a managed Codex turn after it accepts a follow-up but before
//! the provider has recorded it. Only the disposable runner receives signals.
#![cfg(unix)]

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{get, post},
};
use futures_util::stream;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::{Child, Command},
    sync::Notify,
    time::{sleep, timeout},
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    StopTwice,
    Drain,
    Update,
}

#[derive(Default)]
struct Hub {
    attempt: Option<Value>,
    capacity: Arc<Notify>,
    drain: bool,
    cutoffs: usize,
    starts: usize,
    polls: usize,
    update: bool,
    withheld: Option<tokio::time::Instant>,
    completed_at: Option<tokio::time::Instant>,
    updates: usize,
    acks: Vec<String>,
    first_ack_status: Option<StatusCode>,
    captures: Vec<Value>,
    completions: Vec<Value>,
}

type Shared = Arc<Mutex<Hub>>;

async fn events(State(shared): State<Shared>) -> Response {
    let (capacity, update) = {
        let hub = shared.lock().unwrap();
        (hub.capacity.clone(), hub.update)
    };
    let hints = stream::unfold(capacity, move |wake| async move {
        wake.notified().await;
        let hint = if update {
            Event::default()
                .event("ready")
                .data(r#"{"seq":1,"release":"next"}"#)
        } else {
            Event::default()
                .event("runner")
                .data(r#"{"kind":"capacity"}"#)
        };
        Some((Ok::<_, Infallible>(hint), wake))
    });
    Sse::new(hints).into_response()
}

async fn inputs(State(shared): State<Shared>) -> Json<Value> {
    {
        let mut hub = shared.lock().unwrap();
        hub.polls += 1;
        if !hub.update || hub.polls == 1 {
            return Json(
                json!({"messages":[{"id":"m-late","body":"Include July.","from_actor":"human:test"}]}),
            );
        }
        assert!(hub.withheld.replace(tokio::time::Instant::now()).is_none());
    }
    // Leave the second read unanswered even during interruption.
    std::future::pending().await
}

async fn serve(
    State(shared): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let mut hub = shared.lock().unwrap();
    let data = match uri.path() {
        "/api/v2/runners/desired" if hub.update => {
            json!({"features":{"runner_drain":true,"planned_drain":true}})
        }
        "/api/v2/runners/desired" => json!({}),
        "/api/v2/runners/assignments" => json!([{"bot":"ops","config":{"runtime":"codex"}}]),
        "/api/v2/runners/heartbeat" if hub.drain => {
            hub.cutoffs += 1;
            json!({"burst_lease":{"confirmed_at_ms":1,"run_seconds":0,"draining":true}})
        }
        "/api/v2/runners/heartbeat" => json!({"turns_at_once":1}),
        "/api/v2/jobs/claim" => json!({"attempt":hub.attempt.take()}),
        "/api/v2/attempts/a-cut/start-place" => json!({"reserved":true}),
        "/api/v2/attempts/a-cut/started" => {
            hub.starts += 1;
            json!({"started":true})
        }
        "/api/v2/attempts/a-cut/renew" => json!({"lease_seconds":120}),
        "/api/v2/synthetic/update" => {
            assert_eq!(hub.completions.len(), 1);
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"release":"next"})
            );
            hub.updates += 1;
            json!({"accepted":true})
        }
        "/api/v2/attempts/a-cut/inputs/m-late/ack" => {
            hub.acks
                .push(headers["idempotency-key"].to_str().unwrap().into());
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({}));
            if let Some(status) = hub.first_ack_status.take() {
                return (status, Json(json!({"error":{"code":"synthetic"}}))).into_response();
            }
            json!({})
        }
        "/api/v2/attempts/a-cut/events" => {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        "/api/v2/attempts/a-cut/capture" => {
            hub.captures.push(serde_json::from_slice(&bytes).unwrap());
            json!({})
        }
        "/api/v2/attempts/a-cut/complete" => {
            hub.completed_at = Some(tokio::time::Instant::now());
            hub.completions
                .push(serde_json::from_slice(&bytes).unwrap());
            json!({"accepted":true})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

fn reader(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(1))?;
    Ok(db)
}

fn input_phase(db: &Connection) -> Result<String> {
    Ok(db.query_row(
        "SELECT COALESCE((SELECT phase FROM inputs
         WHERE attempt_id='a-cut' AND message_id='m-late'), '')",
        [],
        |row| row.get(0),
    )?)
}

async fn cut_after_steer(child: &mut Child, hub: &Shared, path: &Path, cut: Cut) -> Result<()> {
    loop {
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("runner exited before the cut with {status}");
        }
        let polling = {
            let seen = hub.lock().unwrap();
            ensure!(seen.completions.is_empty(), "turn ended before the cut");
            ensure!(seen.acks.is_empty(), "input acknowledged before the cut");
            seen.polls > 0 && (cut != Cut::Update || seen.withheld.is_some())
        };
        if polling && input_phase(&reader(path)?)? == "steered" {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    match cut {
        Cut::StopTwice => {
            let pid = libc::pid_t::try_from(child.id().context("missing child PID")?)?;
            ensure!(pid > 0);
            // Two different signals avoid coalescing identical pending signals.
            // SAFETY: this is the positive PID of our own unreaped test child.
            for signal in [libc::SIGTERM, libc::SIGINT] {
                if unsafe { libc::kill(pid, signal) } != 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
        }
        Cut::Update => hub.lock().unwrap().capacity.notify_one(),
        Cut::Drain => {
            let mut seen = hub.lock().unwrap();
            seen.drain = true;
            seen.capacity.notify_one();
        }
    }
    let status = child.wait().await?;
    ensure!(status.success(), "runner failed with {status}");
    Ok(())
}

fn check_capture(trace: &Value, late: bool) -> Result<()> {
    assert_eq!(trace["provider"], "codex");
    assert_eq!(trace["truncated"], false);
    assert_eq!(trace["dropped_bytes"], 0);
    let mut order = Vec::new();
    for line in trace["frames"].as_str().context("missing frames")?.lines() {
        let row: Value = serde_json::from_str(line)?;
        let frame = &row["frame"];
        match (row["dir"].as_str(), frame["method"].as_str()) {
            (Some("start"), _) => {
                assert_eq!(row["provider"], "codex");
                order.push("child");
            }
            (Some("out"), Some("turn/start")) => order.push("start"),
            (Some("out"), Some("turn/steer")) => order.push("steer"),
            (Some("out"), Some("turn/interrupt")) => order.push("interrupt"),
            (Some("in"), Some("item/started"))
                if frame["params"]["item"]["type"] == "userMessage" =>
            {
                order.push("recorded");
            }
            (Some("in"), Some("turn/completed")) => order.push("end"),
            _ => (),
        }
    }
    let mut expected = vec!["child", "start", "steer", "interrupt"];
    if late {
        expected.push("recorded");
    }
    expected.push("end");
    assert_eq!(order, expected);
    Ok(())
}

async fn exercise(case: &str, cut: Cut, first_ack_status: Option<StatusCode>) -> Result<()> {
    let root = tempfile::tempdir()?;
    let database = root.path().join("runner-state/runner.sqlite");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    let settings = json!({"synthetic":true,"capacity":1,"url":url,"integrations":{"follow":{"drain_timeout_seconds":1}}});
    std::fs::write(&config, settings.to_string())?;
    let attempt = json!({
        "id":"a-cut","job_id":"j-cut","bot":"ops","lane":"task","lease_seconds":120,
        "conversation":{"id":"c-cut","kind":"task"},"history":[],
        "message":{"id":"m-first","from_actor":"human:test","body":"Summarize June."},
        "config":{"runtime":"codex","model":"synthetic","synthetic_case":case,"capture_stream":"on"}
    });
    let shared = Arc::new(Mutex::new(Hub {
        attempt: Some(attempt),
        update: cut == Cut::Update,
        first_ack_status,
        ..Hub::default()
    }));
    let app = Router::new()
        .route("/api/v2/runners/me/events", get(events))
        .route("/api/v2/attempts/a-cut/inputs", post(inputs))
        .fallback(serve)
        .with_state(shared.clone());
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
        .arg("run")
        .spawn()?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let work = cut_after_steer(&mut child, &shared, &database, cut);
    let result = timeout(Duration::from_secs(20), work).await;
    server.abort();
    result??;

    let db = reader(&database)?;
    let (phase, stored): (String, String) = db.query_row(
        "SELECT phase, completion FROM attempts WHERE id='a-cut'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(phase, "synced");
    let completion: Value = serde_json::from_str(&stored)?;
    let hub = shared.lock().unwrap();
    assert_eq!(hub.cutoffs, usize::from(cut == Cut::Drain));
    if cut == Cut::Update {
        assert_eq!(hub.updates, 1);
        assert_eq!(hub.polls, 2);
        let elapsed =
            hub.completed_at.context("no completion")? - hub.withheld.context("no held poll")?;
        assert!(
            (Duration::from_millis(950)..Duration::from_secs(5)).contains(&elapsed),
            "{elapsed:?}"
        );
    }
    assert_eq!(hub.starts, 1);
    assert!(hub.polls > 0);
    assert_eq!(hub.completions.len(), 1);
    assert_eq!(hub.completions[0], completion);
    assert_eq!(completion["outcome"], "interrupted");
    assert_eq!(hub.captures.len(), 1);
    let late = case == "cut-late";
    check_capture(&hub.captures[0], late)?;
    if late {
        assert_eq!(input_phase(&db)?, "applied");
        let count = if first_ack_status == Some(StatusCode::SERVICE_UNAVAILABLE) {
            2
        } else {
            1
        };
        assert_eq!(hub.acks, vec!["input-ack:a-cut:m-late"; count]);
        assert!(completion.get("undelivered").is_none());
    } else {
        assert_eq!(input_phase(&db)?, "carried");
        assert!(hub.acks.is_empty());
        assert_eq!(completion["undelivered"], json!(["m-late"]));
    }
    Ok(())
}

#[tokio::test]
async fn late_read_survives_an_absent_ack_route_and_a_retried_ack() -> Result<()> {
    for status in [StatusCode::NOT_FOUND, StatusCode::SERVICE_UNAVAILABLE] {
        exercise("cut-late", Cut::StopTwice, Some(status)).await?;
    }
    Ok(())
}

#[tokio::test]
async fn unread_follow_up_survives_either_cut_without_ack() -> Result<()> {
    for cut in [Cut::StopTwice, Cut::Drain] {
        exercise("cut-unread", cut, None)
            .await
            .with_context(|| format!("{cut:?}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn late_record_during_either_cut_acks_once_without_resteering() -> Result<()> {
    for cut in [Cut::StopTwice, Cut::Drain] {
        exercise("cut-late", cut, None)
            .await
            .with_context(|| format!("{cut:?}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn unanswered_second_poll_preserves_the_accepted_steer_across_update() -> Result<()> {
    for case in ["cut-unread", "cut-late"] {
        exercise(case, Cut::Update, None)
            .await
            .with_context(|| case)?;
    }
    Ok(())
}
