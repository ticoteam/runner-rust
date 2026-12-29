//! Order turns that want one checkout, through the runner's own executable.
//! The hub, the repository and the provider are all local fixtures.
#![cfg(unix)]

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{jobs::Jobs, state::Config};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::CString,
    fs,
    os::unix::ffi::OsStrExt,
    path::Path as FilePath,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, sync::Notify, time::timeout};

const REPO: &str = "acme/demo";

#[derive(Default)]
struct Trace {
    claims: VecDeque<Value>,
    /// Held as a running turn would hold it, until everyone is waiting.
    checkout: Option<fs::File>,
    expected: usize,
    waiting: Vec<String>,
    started: Vec<String>,
    events: BTreeMap<String, Vec<Value>>,
    completions: BTreeMap<String, Value>,
}

#[derive(Default)]
struct Hub {
    trace: Mutex<Trace>,
    waited: Notify,
}

async fn claim(State(hub): State<Arc<Hub>>) -> Json<Value> {
    let (row, first) = {
        let mut trace = hub.trace.lock().unwrap();
        let first = trace.claims.len() == trace.expected;
        (trace.claims.pop_front(), first)
    };
    // Hand out the next turn only once the one before it is in line.
    if row.is_some() && !first {
        hub.waited.notified().await;
    }
    Json(json!({"attempt":row}))
}

async fn attempt(
    State(hub): State<Arc<Hub>>,
    Path((id, operation)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    Json(match operation.as_str() {
        "start-place" if body["waiting"].is_string() => {
            trace.waiting.push(id);
            if trace.waiting.len() == trace.expected
                && let Some(checkout) = trace.checkout.take()
            {
                checkout.unlock().unwrap();
            }
            hub.waited.notify_one();
            json!({"reserved":false})
        }
        "start-place" => json!({"reserved":true}),
        "started" => {
            trace.started.push(id);
            json!({"started":true})
        }
        "events" => {
            let events = trace.events.entry(id).or_default();
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], events.len() + 1);
                events.push(event.clone());
            }
            json!({"ack_seq":events.len()})
        }
        "complete" => {
            assert!(trace.completions.insert(id, body).is_none());
            json!({"accepted":true})
        }
        "renew" => json!({"lease_seconds":60}),
        "inputs" => json!({"messages":[]}),
        _ => json!({}),
    })
}

fn turn(id: &str, from: &str) -> Value {
    json!({"id":id,"bot":id,"generation":1,"lane":"main","conversation":{"id":id},
        "lease_seconds":60,"start_reservation_seconds":180,
        "message":{"id":id,"body":"hello","from_actor":from},
        "config":{"runtime":"codex","model":"synthetic","synthetic_case":"checkout",
            "repo":REPO}})
}

/// Run the turns to the end and return what the hub saw. `ready` can change
/// the seeded store, and returns the lock on the checkout if it took it.
async fn exercise(
    root: &FilePath,
    turns: Vec<Value>,
    ready: impl FnOnce(&FilePath) -> Result<Option<fs::File>>,
) -> Result<Trace> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let config = root.join("runner.json");
    fs::write(
        &config,
        json!({"synthetic":true,"capacity":3,
            "url":format!("http://{}", listener.local_addr()?)})
        .to_string(),
    )?;
    let store = Config::open(&config)?.store()?;
    let jobs = Jobs::new(&store.0)?;
    let row = json!({"repo":REPO,"files":{"note":"one"}});
    for operation in ["seed", "sync"] {
        jobs.worktree(operation, &row).await?;
    }
    let checkout = ready(&store.0)?;
    let hub = Arc::new(Hub {
        trace: Mutex::new(Trace {
            expected: turns.len(),
            claims: turns.into(),
            checkout,
            ..Default::default()
        }),
        ..Default::default()
    });
    let app = Router::new()
        .route(
            "/api/v2/runners/heartbeat",
            post(|| async { Json(json!({"turns_at_once":3,"start_places":true})) }),
        )
        .route("/api/v2/jobs/claim", post(claim))
        .route("/api/v2/attempts/{id}/{operation}", post(attempt))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_session":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(40),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root)
            .kill_on_drop(true)
            .arg("--config")
            .arg(&config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    let trace = std::mem::take(&mut *hub.trace.lock().unwrap());
    let output = output.with_context(|| {
        format!(
            "stuck: waiting={:?}, started={:?}",
            trace.waiting, trace.started
        )
    })??;
    ensure!(
        output.status.success(),
        "runner failed with {:?}",
        output.status.code()
    );
    let db = Connection::open_with_flags(
        store.0.join("runner.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let rows: i64 = db.query_row("SELECT count(*) FROM attempts", [], |row| row.get(0))?;
    assert_eq!(rows, i64::try_from(trace.expected)?);
    assert_eq!(trace.completions.len(), trace.expected);
    for (id, body) in &trace.completions {
        let (phase, ack, saved): (String, i64, String) = db.query_row(
            "SELECT phase,ack,completion FROM attempts WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(phase, "synced");
        assert_eq!(
            usize::try_from(ack)?,
            trace.events.get(id).map_or(0, Vec::len)
        );
        assert_eq!(serde_json::from_str::<Value>(&saved)?, *body);
    }
    Ok(trace)
}

#[tokio::test]
async fn a_person_who_arrives_later_runs_in_the_checkout_before_a_waiting_routine() -> Result<()> {
    let root = tempfile::tempdir()?;
    let turns = vec![
        turn("routine", "bot:scheduler"),
        turn("person", "human:reader"),
    ];
    let trace = exercise(root.path(), turns, |store| {
        let name = format!("{:x}", Sha256::digest(format!("repository:{REPO}")));
        let checkout = fs::OpenOptions::new()
            .write(true)
            .open(store.join(format!("jobs/locks/{name}.lock")))?;
        checkout.try_lock()?;
        Ok(Some(checkout))
    })
    .await?;
    assert_eq!(trace.waiting, ["routine", "person"]);
    assert_eq!(trace.started, ["person", "routine"]);
    for body in trace.completions.values() {
        assert_eq!(body["outcome"], "completed");
        assert_eq!(body["text"], "base");
    }
    Ok(())
}

#[tokio::test]
async fn a_task_whose_checkout_expires_ends_unstarted_without_its_fallback() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut row = turn("task", "human:reader");
    row["lane"] = json!("task:cold");
    row["task"] = json!({"id":"cold"});
    row["checkout_timeout_ms"] = json!(2000);
    row["config"]["fallback"] = json!({"runtime":"claude","model":"fixture"});
    let trace = exercise(root.path(), vec![row], |store| {
        // Git reads this file while it writes a checkout. No one ever opens
        // the other end, so the copy cannot finish.
        let info = store.join("jobs/workspace/repos/acme__demo/.git/info");
        fs::create_dir_all(&info)?;
        let name = CString::new(info.join("attributes").as_os_str().as_bytes())?;
        // SAFETY: the name is a valid C string for the whole call.
        let status = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        ensure!(status == 0, "could not make a pipe");
        Ok(None)
    })
    .await?;
    assert_eq!(trace.waiting, ["task"]);
    assert!(trace.started.is_empty());
    let errors: Vec<_> = trace.events["task"]
        .iter()
        .filter(|row| row["payload"]["error_type"] == "CheckoutTimeout")
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["kind"], "diagnostic");
    assert!(
        errors[0]["payload"]["runner_error"]
            .as_str()
            .unwrap()
            .starts_with("the task's checkout did not finish in time")
    );
    let body = &trace.completions["task"];
    assert_eq!(body["outcome"], "interrupted");
    let text = body["text"].as_str().context("missing explanation")?;
    assert!(
        text.contains("the task's checkout did not finish in time"),
        "{text}"
    );
    let store = Config::open(&root.path().join("runner.json"))?.store()?;
    let workspace = store.0.join("jobs/workspace");
    for folder in fs::read_dir(workspace.join("sessions"))? {
        assert!(!folder?.path().join("cold").exists());
    }
    let git = workspace.join("repos/acme__demo/.git");
    assert!(!git.join("refs/heads/tico-session/cold").exists());
    let registrations = git.join("worktrees");
    assert!(!registrations.exists() || fs::read_dir(registrations)?.next().is_none());
    Ok(())
}
