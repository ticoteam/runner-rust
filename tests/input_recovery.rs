//! Abruptly lose a disposable runner after Codex accepts an input but
//! before any matching user message arrives. Keep the hub and disk alive.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use runner_rust::state::{self, Config, Store};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::{Child, Command},
    time::{sleep, timeout},
};

#[derive(Default)]
struct Hub {
    claimed: bool,
    starts: usize,
    thread: Value,
    polls: usize,
    acks: usize,
    last_seq: u64,
    completions: Vec<(String, Value)>,
}

type Shared = Arc<Mutex<Hub>>;

async fn serve(
    State(shared): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let mut hub = shared.lock().unwrap();
    let body = match uri.path() {
        "/api/v2/runners/me/events" => return "".into_response(),
        "/api/v2/runners/desired" => json!({}),
        "/api/v2/runners/assignments" => json!([{"bot":"ops","config":{"runtime":"codex"}}]),
        "/api/v2/runners/heartbeat" => json!({"turns_at_once":1}),
        "/api/v2/jobs/claim" if !hub.claimed => {
            hub.claimed = true;
            json!({"attempt":{
                "id":"a-crash","job_id":"j-crash","bot":"ops","lane":"task","lease_seconds":120,
                "conversation":{"id":"c-crash","kind":"task"},"history":[],
                "message":{"id":"m-first","from_actor":"human:test","body":"List the months."},
                "config":{"runtime":"codex","model":"synthetic","synthetic_case":"cut-unread"}
            }})
        }
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/attempts/a-crash/start-place" => json!({"reserved":true}),
        "/api/v2/attempts/a-crash/started" => {
            hub.starts += 1;
            hub.thread =
                serde_json::from_slice::<Value>(&bytes).expect("invalid started body")["thread_id"]
                    .clone();
            json!({"started":true})
        }
        "/api/v2/attempts/a-crash/renew" => json!({"lease_seconds":120}),
        "/api/v2/attempts/a-crash/inputs" => {
            hub.polls += 1;
            json!({"messages":[{"id":"m-next","body":"Start in June.","from_actor":"human:test"}]})
        }
        path if path.ends_with("/ack") => {
            hub.acks += 1;
            json!({})
        }
        "/api/v2/attempts/a-crash/events" => {
            let batch: Value = serde_json::from_slice(&bytes).unwrap();
            let rows = batch["events"].as_array().unwrap();
            hub.last_seq = rows.last().unwrap()["seq"].as_u64().unwrap();
            json!({"ack_seq":hub.last_seq})
        }
        "/api/v2/attempts/a-crash/complete" => {
            let key = headers["idempotency-key"].to_str().unwrap().to_owned();
            hub.completions
                .push((key, serde_json::from_slice(&bytes).unwrap()));
            json!({"accepted":true})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(body).into_response()
}

fn reader(store: &Store) -> Result<Connection> {
    let path = store.0.join("runner.sqlite");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(1))?;
    Ok(db)
}

async fn crash(child: &mut Child, shared: &Shared, store: &Store) -> Result<usize> {
    loop {
        ensure!(child.try_wait()?.is_none(), "runner exited before steer");
        if shared.lock().unwrap().polls > 0 {
            let ready: bool = reader(store)?.query_row(
                "SELECT EXISTS(SELECT 1 FROM inputs WHERE attempt_id='a-crash'
                 AND message_id='m-next' AND phase='steered')",
                [],
                |row| row.get(0),
            )?;
            if ready {
                break;
            }
        }
        sleep(Duration::from_millis(10)).await;
    }
    child.kill().await?;
    let hub = shared.lock().unwrap();
    assert_eq!(hub.starts, 1);
    assert_eq!(hub.acks, 0);
    assert!(hub.completions.is_empty());
    assert!(store.pending("a-crash")?.is_file());
    assert!(!store.done("a-crash")?.try_exists()?);
    Ok(hub.polls)
}

fn check_recovery(store: &Store, hub: &Hub, polls: usize) -> Result<()> {
    assert_eq!(hub.starts, 1);
    assert_eq!(hub.polls, polls);
    assert_eq!(hub.acks, 0);
    let sessions = Connection::open_with_flags(
        store.0.join("continuity.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let confirmed: String = sessions.query_row(
        "SELECT thread FROM bindings WHERE owner IS NULL AND interrupted=1
           AND side=0 AND cursor IS NULL AND proposal IS NULL",
        [],
        |row| row.get(0),
    )?;
    assert!(!confirmed.is_empty());
    assert_eq!(hub.thread, confirmed);
    assert_eq!(hub.completions.len(), 1);
    let (key, posted) = &hub.completions[0];
    assert_eq!(key, "complete:a-crash");
    assert_eq!(posted["outcome"], "interrupted");
    assert_eq!(posted["undelivered"], json!(["m-next"]));
    assert_eq!(posted["last_seq"], hub.last_seq);
    assert!(posted.get("error").is_none());

    let db = reader(store)?;
    let saved: String = db.query_row(
        "SELECT a.completion FROM attempts a JOIN inputs i ON i.attempt_id=a.id
         WHERE a.id='a-crash' AND a.phase='synced' AND a.ack=?1
         AND i.message_id='m-next' AND i.phase='carried'",
        [i64::try_from(hub.last_seq)?],
        |row| row.get(0),
    )?;
    let saved: Value = serde_json::from_str(&saved)?;
    assert!(!store.pending("a-crash")?.try_exists()?);
    assert_eq!(state::read::<Value>(&store.done("a-crash")?)?, saved);
    // The local restart marker can use a different reason field on disk.
    for field in ["outcome", "undelivered", "last_seq"] {
        assert_eq!(saved[field], posted[field]);
    }
    Ok(())
}

#[tokio::test]
async fn restart_carries_accepted_unread_input_exactly_once() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    state::write(&config, &json!({"synthetic":true,"capacity":1,"url":url}))?;
    let store = Config::open(&config)?.store()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
    command
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .arg("--config")
        .arg(config)
        .args(["run", "--once"]);
    let shared = Arc::new(Mutex::new(Hub::default()));
    let app = Router::new().fallback(serve).with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(Duration::from_secs(30), async {
        let mut child = command.spawn()?;
        let polls = crash(&mut child, &shared, &store).await?;
        // Recovery must settle on the first restart and stay quiet on the next.
        for restart in 1..=2 {
            let status = command.status().await?;
            ensure!(status.success(), "restart {restart} failed with {status}");
            check_recovery(&store, &shared.lock().unwrap(), polls)?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    server.abort();
    result?
}
