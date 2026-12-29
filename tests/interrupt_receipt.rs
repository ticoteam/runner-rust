//! A provider that ends its own turn as interrupted leaves one durable
//! receipt after its earlier rows. A stop, a refused result, a failed state
//! write or a killed runner must neither invent, lose nor repeat it.
#![cfg(unix)]

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path as Route, State},
    http::{HeaderMap, StatusCode},
    response::sse::{Event, Sse},
    routing::{get, post},
};
use futures_util::{Stream, stream};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    net::TcpListener,
    process::{Child, Command},
    sync::Semaphore,
    task::JoinHandle,
    time::{sleep, timeout},
};

const ID: &str = "a-receipt";
const INPUT: &str = "m-late";
const LIMIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Trace {
    attempt: Option<Value>,
    /// SQL to run once the runner has opened its database.
    fault: Option<&'static str>,
    /// Answer the follow-up poll with a message.
    follow_up: bool,
    /// Take no upload that holds a receipt.
    refuse_receipt: bool,
    refuse_result: Option<(StatusCode, &'static str)>,
    polls: usize,
    /// Every attempt request, in arrival order.
    calls: Vec<String>,
    rows: Vec<Value>,
    /// Uploads that held a receipt, whether or not they were taken.
    receipts: Vec<(String, Value)>,
    captures: Vec<Value>,
    results: Vec<Value>,
}

struct Hub {
    database: PathBuf,
    trace: Mutex<Trace>,
    /// Held until the test has counted the provider processes.
    input: Semaphore,
    result: Semaphore,
}

type Shared = Arc<Hub>;
type Reply = (StatusCode, Json<Value>);

fn ok(body: Value) -> Reply {
    (StatusCode::OK, Json(body))
}

fn bad(status: StatusCode, code: &str) -> Reply {
    (
        status,
        Json(json!({"error":{"code":code,"detail":"Synthetic refusal"}})),
    )
}

fn is_receipt(row: &Value) -> bool {
    row["kind"] == "diagnostic" && row["payload"]["interruption_complete"] == true
}

fn receipts(rows: &[Value]) -> usize {
    rows.iter().filter(|row| is_receipt(row)).count()
}

async fn quiet() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    Sse::new(stream::pending())
}

async fn claim(State(hub): State<Shared>) -> Json<Value> {
    let mut trace = hub.trace.lock().unwrap();
    if let Some(sql) = trace.fault.take() {
        Connection::open(&hub.database)
            .and_then(|db| {
                db.busy_timeout(Duration::from_secs(2))?;
                db.execute_batch(sql)
            })
            .expect("fixture fault");
    }
    Json(json!({"attempt":trace.attempt.take()}))
}

async fn attempt(
    State(hub): State<Shared>,
    Route((id, operation)): Route<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Reply {
    assert_eq!(id, ID);
    hub.trace.lock().unwrap().calls.push(operation.clone());
    match operation.as_str() {
        "start-place" => ok(json!({"reserved":true})),
        "started" => ok(json!({"started":true})),
        "renew" => ok(json!({"lease_seconds":120})),
        "inputs" => {
            hub.trace.lock().unwrap().polls += 1;
            hub.input.acquire().await.unwrap().forget();
            hub.input.add_permits(1);
            let messages = if hub.trace.lock().unwrap().follow_up {
                json!([{"id":INPUT,"from_actor":"human:test","body":"Include July."}])
            } else {
                json!([])
            };
            ok(json!({"messages":messages}))
        }
        "events" => {
            let batch = body["events"].as_array().unwrap();
            let mut trace = hub.trace.lock().unwrap();
            if batch.iter().any(is_receipt) {
                let key = headers["idempotency-key"].to_str().unwrap().to_owned();
                trace.receipts.push((key, body.clone()));
                if trace.refuse_receipt {
                    return bad(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
                }
            }
            for row in batch {
                let seq = usize::try_from(row["seq"].as_u64().unwrap()).unwrap();
                match trace.rows.get(seq - 1) {
                    Some(known) => assert_eq!(known, row),
                    None => {
                        assert_eq!(seq, trace.rows.len() + 1);
                        trace.rows.push(row.clone());
                    }
                }
            }
            ok(json!({"ack_seq":trace.rows.len()}))
        }
        "capture" => {
            hub.trace.lock().unwrap().captures.push(body);
            ok(json!({}))
        }
        "complete" => {
            assert_eq!(headers["idempotency-key"], format!("complete:{ID}"));
            let refused = {
                let mut trace = hub.trace.lock().unwrap();
                trace.results.push(body);
                trace.refuse_result
            };
            hub.result.acquire().await.unwrap().forget();
            hub.result.add_permits(1);
            refused.map_or_else(
                || ok(json!({"accepted":true})),
                |(status, code)| bad(status, code),
            )
        }
        _ => ok(json!({})),
    }
}

/// Live provider fixtures owned by one runner process.
async fn providers(runner: u32) -> Result<usize> {
    let output = Command::new("ps")
        .args(["-A", "-ww", "-o", "ppid=", "-o", "args="])
        .output()
        .await?;
    ensure!(output.status.success(), "ps failed");
    let owner = runner.to_string();
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some(owner.as_str()) && words.any(|word| word == "__synthetic")
        })
        .count())
}

struct Lab {
    root: TempDir,
    hub: Shared,
    server: JoinHandle<()>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Lab {
    async fn new(case: &str, trace: Trace) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        fs::write(
            root.path().join("runner.json"),
            json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
        )?;
        let attempt_body = json!({
            "id":ID,"job_id":"j-receipt","bot":"ops","lane":"task","lease_seconds":120,
            "conversation":{"id":"c-receipt","kind":"task"},"history":[],
            "message":{"id":"m-first","from_actor":"human:test","body":"Summarize June."},
            "config":{"runtime":"codex","model":"synthetic","synthetic_case":case,
                "capture_stream":"on"}
        });
        let hub = Arc::new(Hub {
            database: root.path().join("runner-state/runner.sqlite"),
            trace: Mutex::new(Trace {
                attempt: Some(attempt_body),
                ..trace
            }),
            input: Semaphore::new(0),
            result: Semaphore::new(0),
        });
        let app = Router::new()
            .route("/api/v2/runners/me/events", get(quiet))
            .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route(
                "/api/v2/runners/heartbeat",
                post(|| async { Json(json!({"turns_at_once":1})) }),
            )
            .route("/api/v2/jobs/claim", post(claim))
            .route("/api/v2/attempts/{id}/{operation}", post(attempt))
            .with_state(hub.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self { root, hub, server })
    }

    fn start(&self, once: bool) -> Result<Child> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
        command
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .env("TICO_FLIGHT_RECORDER", "1")
            .current_dir(self.root.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .arg("--config")
            .arg(self.root.path().join("runner.json"))
            .arg("run");
        if once {
            command.arg("--once");
        }
        Ok(command.spawn()?)
    }

    fn with<T>(&self, read: impl FnOnce(&mut Trace) -> T) -> T {
        read(&mut self.hub.trace.lock().unwrap())
    }

    async fn until(&self, what: &str, done: impl Fn(&Trace) -> bool) -> Result<()> {
        timeout(LIMIT, async {
            while !self.with(|trace| done(trace)) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .with_context(|| format!("never saw {what}"))
    }

    /// Wait for the running turn's first follow-up poll. Exactly one
    /// provider is alive there, and it is released by `hub.input`.
    async fn running(&self, runner: &Child) -> Result<()> {
        self.until("a running turn", |trace| {
            trace.polls > 0
                && trace
                    .rows
                    .iter()
                    .any(|row| row["kind"] == "status" && row["payload"]["state"] == "active")
        })
        .await?;
        let pid = runner.id().context("runner already exited")?;
        assert_eq!(providers(pid).await?, 1);
        self.hub.input.add_permits(1);
        Ok(())
    }

    /// Start again on the same state and hold the recovered result while the
    /// new process is searched for a provider.
    async fn recover(&self) -> Result<()> {
        let posted = self.with(|trace| trace.results.len());
        let mut runner = self.start(true)?;
        self.until("a recovered result", |trace| trace.results.len() > posted)
            .await?;
        assert_eq!(providers(runner.id().context("runner exited")?).await?, 0);
        self.hub.result.add_permits(1);
        ensure!(timeout(LIMIT, runner.wait()).await??.success());
        Ok(())
    }

    fn state(&self, path: &str) -> PathBuf {
        self.root.path().join("runner-state").join(path)
    }

    fn database(&self) -> Result<Connection> {
        let db = Connection::open_with_flags(&self.hub.database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(1))?;
        Ok(db)
    }

    /// Phase, acknowledged sequence and saved result.
    fn saved(&self) -> Result<(String, usize, Option<Value>)> {
        let (phase, ack, body): (String, i64, Option<String>) = self.database()?.query_row(
            "SELECT phase,ack,completion FROM attempts WHERE id=?1",
            [ID],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let body = body.as_deref().map(serde_json::from_str).transpose()?;
        Ok((phase, usize::try_from(ack)?, body))
    }

    fn input_phase(&self) -> Result<Option<String>> {
        Ok(self
            .database()?
            .query_row(
                "SELECT phase FROM inputs WHERE attempt_id=?1 AND message_id=?2",
                [ID, INPUT],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Rows the runner committed locally, including any the hub never took.
    fn journal(&self) -> Result<Vec<Value>> {
        let log = fs::read_to_string(self.state(&format!("delivery/{ID}.jsonl")))?;
        let mut rows = Vec::new();
        for line in log.lines() {
            let entry: Value = serde_json::from_str(line)?;
            rows.extend(entry["Append"].as_array().into_iter().flatten().cloned());
        }
        for (at, row) in rows.iter().enumerate() {
            assert_eq!(row["seq"].as_u64(), Some(u64::try_from(at + 1)?));
        }
        Ok(rows)
    }

    /// Turns that reached a provider, over every run on this state.
    fn turns(&self) -> Result<usize> {
        let path = self.state("flight.ndjson");
        if !path.try_exists()? {
            return Ok(0);
        }
        let mut count = 0;
        for line in fs::read_to_string(path)?.lines() {
            let row: Value = serde_json::from_str(line)?;
            if row["kind"] == "runner.turn" && row["attempt"] == ID {
                assert!(row["phases"]["harness_spawned"].is_u64());
                count += 1;
            }
        }
        Ok(count)
    }

    fn starts(&self) -> usize {
        self.with(|trace| trace.calls.iter().filter(|call| *call == "started").count())
    }
}

/// The receipt is the last row, after output that was drained before it.
fn check_order(rows: &[Value]) {
    assert_eq!(receipts(rows), 1, "{rows:?}");
    assert!(is_receipt(rows.last().unwrap()), "{rows:?}");
    let active = rows
        .iter()
        .position(|row| row["kind"] == "status" && row["payload"]["state"] == "active");
    assert!(active.is_some_and(|at| at + 1 < rows.len()), "{rows:?}");
}

/// Methods received from the only provider the capture saw.
fn received(capture: &Value) -> Result<Vec<String>> {
    assert_eq!(capture["truncated"], false);
    let mut children = 0;
    let mut methods = Vec::new();
    for line in capture["frames"]
        .as_str()
        .context("missing frames")?
        .lines()
    {
        let row: Value = serde_json::from_str(line)?;
        match row["dir"].as_str() {
            Some("start") => children += 1,
            Some("in") => {
                methods.extend(row["frame"]["method"].as_str().map(str::to_owned));
            }
            _ => (),
        }
    }
    assert_eq!(children, 1);
    Ok(methods)
}

fn follow_up() -> Trace {
    Trace {
        follow_up: true,
        ..Trace::default()
    }
}

#[tokio::test]
async fn an_acknowledged_interruption_is_the_last_durable_row() -> Result<()> {
    let lab = Lab::new("unread", follow_up()).await?;
    lab.hub.result.add_permits(1);
    let mut runner = lab.start(true)?;
    lab.running(&runner).await?;
    ensure!(timeout(LIMIT, runner.wait()).await??.success());

    let rows = lab.with(|trace| trace.rows.clone());
    check_order(&rows);
    let results = lab.with(|trace| trace.results.clone());
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["outcome"], "interrupted");
    assert_eq!(results[0]["text"], "");
    assert_eq!(results[0]["last_seq"], rows.len());
    assert_eq!(results[0]["undelivered"], json!([INPUT]));
    let (phase, ack, saved) = lab.saved()?;
    assert_eq!((phase.as_str(), ack), ("synced", rows.len()));
    assert_eq!(saved.as_ref(), Some(&results[0]));
    let captures = lab.with(|trace| trace.captures.clone());
    assert_eq!(captures.len(), 1);
    assert!(received(&captures[0])?.contains(&"turn/completed".to_owned()));
    assert_eq!((lab.starts(), lab.turns()?), (1, 1));
    Ok(())
}

#[tokio::test]
async fn a_stop_never_claims_the_provider_ended_the_turn_itself() -> Result<()> {
    // The first provider confirms the stop. The second acknowledges the
    // request, never ends its turn and is killed.
    for (case, ended) in [("hang", true), ("hang-interrupt", false)] {
        let lab = Lab::new(case, Trace::default()).await?;
        lab.hub.result.add_permits(1);
        let mut runner = lab.start(false)?;
        lab.running(&runner).await?;
        let pid = libc::pid_t::try_from(runner.id().context("runner exited")?)?;
        ensure!(pid > 0);
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: this is the positive PID of our own unreaped child.
            if unsafe { libc::kill(pid, signal) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        ensure!(timeout(LIMIT, runner.wait()).await??.success(), "{case}");

        let rows = lab.with(|trace| trace.rows.clone());
        assert_eq!(receipts(&rows), 0, "{case}: {rows:?}");
        let results = lab.with(|trace| trace.results.clone());
        assert_eq!(results.len(), 1, "{case}");
        assert_eq!(results[0]["outcome"], "interrupted", "{case}");
        let (phase, ack, saved) = lab.saved()?;
        assert_eq!((phase.as_str(), ack), ("synced", rows.len()), "{case}");
        assert_eq!(saved.as_ref(), Some(&results[0]), "{case}");
        let captures = lab.with(|trace| trace.captures.clone());
        assert_eq!(captures.len(), 1, "{case}");
        let methods = received(&captures[0])?;
        assert_eq!(methods.iter().any(|m| m == "turn/completed"), ended);
        assert_eq!((lab.starts(), lab.turns()?), (1, 1), "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_result_keeps_its_receipt_and_is_never_sent_again() -> Result<()> {
    for (status, code) in [
        (StatusCode::UNPROCESSABLE_ENTITY, "validation"),
        (StatusCode::CONFLICT, "stale_lease"),
    ] {
        let lab = Lab::new(
            "unread",
            Trace {
                refuse_result: Some((status, code)),
                ..follow_up()
            },
        )
        .await?;
        lab.hub.result.add_permits(1);
        let mut runner = lab.start(true)?;
        lab.running(&runner).await?;
        ensure!(timeout(LIMIT, runner.wait()).await??.success(), "{code}");

        let lost = code == "stale_lease";
        let check = || -> Result<()> {
            let rows = lab.journal()?;
            check_order(&rows);
            assert_eq!(lab.with(|trace| trace.rows.clone()), rows, "{code}");
            let results = lab.with(|trace| trace.results.clone());
            assert_eq!(results.len(), 1, "{code}");
            let (phase, ack, saved) = lab.saved()?;
            assert_eq!((phase.as_str(), ack), ("historical", rows.len()), "{code}");
            // A lost lease leaves no result that could be mistaken for ours.
            assert_eq!(saved.as_ref(), (!lost).then_some(&results[0]), "{code}");
            assert_eq!((lab.starts(), lab.turns()?), (1, 1), "{code}");
            Ok(())
        };
        check()?;
        let fence = if lost { "lost" } else { "refused" };
        assert!(lab.state(&format!("delivery/{ID}.{fence}")).is_file());

        let calls = lab.with(|trace| trace.calls.len());
        let mut runner = lab.start(true)?;
        ensure!(timeout(LIMIT, runner.wait()).await??.success(), "{code}");
        assert_eq!(lab.with(|trace| trace.calls.len()), calls, "{code}");
        check()?;
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_state_write_keeps_only_the_rows_before_it() -> Result<()> {
    // The first write fails before the provider can see the follow-up, so
    // the turn has not ended. The second fails after the receipt.
    for (phase, acknowledged) in [("dispatching", false), ("carried", true)] {
        let fault = if acknowledged {
            "CREATE TRIGGER planted BEFORE UPDATE ON inputs WHEN NEW.phase='carried'
             BEGIN SELECT RAISE(ABORT,'planted failure'); END;"
        } else {
            "CREATE TRIGGER planted BEFORE INSERT ON inputs WHEN NEW.phase='dispatching'
             BEGIN SELECT RAISE(ABORT,'planted failure'); END;"
        };
        let lab = Lab::new(
            "unread",
            Trace {
                fault: Some(fault),
                ..follow_up()
            },
        )
        .await?;
        let mut runner = lab.start(true)?;
        lab.running(&runner).await?;
        ensure!(!timeout(LIMIT, runner.wait()).await??.success(), "{phase}");

        let kept = lab.journal()?;
        assert_eq!(receipts(&kept), usize::from(acknowledged), "{kept:?}");
        if acknowledged {
            check_order(&kept);
        }
        assert!(lab.with(|trace| trace.results.is_empty()), "{phase}");
        assert_eq!(lab.saved()?.0, "running", "{phase}");
        let before = acknowledged.then(|| "steered".to_owned());
        assert_eq!(lab.input_phase()?, before, "{phase}");

        Connection::open(&lab.hub.database)?.execute_batch("DROP TRIGGER planted")?;
        lab.recover().await?;
        assert_eq!(lab.journal()?, kept, "{phase}");
        assert_eq!(lab.with(|trace| trace.rows.clone()), kept, "{phase}");
        let results = lab.with(|trace| trace.results.clone());
        assert_eq!(results.len(), 1, "{phase}");
        assert_eq!(results[0]["outcome"], "interrupted", "{phase}");
        assert_eq!(results[0]["last_seq"], kept.len(), "{phase}");
        if acknowledged {
            assert_eq!(results[0]["undelivered"], json!([INPUT]));
            assert_eq!(lab.input_phase()?.as_deref(), Some("carried"));
        }
        let (state, ack, _) = lab.saved()?;
        assert_eq!((state.as_str(), ack), ("synced", kept.len()), "{phase}");
        assert_eq!((lab.starts(), lab.turns()?), (1, 1), "{phase}");
    }
    Ok(())
}

#[tokio::test]
async fn a_killed_runner_replays_the_same_receipt_without_a_provider() -> Result<()> {
    let lab = Lab::new(
        "unread",
        Trace {
            refuse_receipt: true,
            ..follow_up()
        },
    )
    .await?;
    let mut runner = lab.start(true)?;
    lab.running(&runner).await?;
    lab.until("an unacknowledged receipt", |trace| {
        !trace.receipts.is_empty()
    })
    .await?;
    // The claim leaves a provisional result with an error. Wait until the
    // turn has replaced it with its own.
    let pending = lab.state(&format!("pending/{ID}.json"));
    let saved = timeout(LIMIT, async {
        loop {
            let body: Value = serde_json::from_slice(&fs::read(&pending)?)?;
            if body.get("error").is_none() {
                return anyhow::Ok(body);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    // Tokio sends SIGKILL and reaps the runner. Nothing is flushed.
    runner.kill().await?;
    let kept = lab.journal()?;
    check_order(&kept);
    assert!(lab.with(|trace| trace.results.is_empty()));
    assert_eq!(lab.with(|trace| receipts(&trace.rows)), 0);
    assert_eq!(lab.saved()?.0, "running");
    assert_eq!(saved["outcome"], "interrupted");

    lab.with(|trace| trace.refuse_receipt = false);
    lab.recover().await?;
    assert_eq!(lab.journal()?, kept);
    assert_eq!(lab.with(|trace| trace.rows.clone()), kept);
    // Each retry before and after the restart is the same request.
    let uploads = lab.with(|trace| trace.receipts.clone());
    assert!(uploads.len() >= 2);
    assert!(uploads.iter().all(|sent| *sent == uploads[0]));
    let results = lab.with(|trace| trace.results.clone());
    let mut expected = saved;
    expected["last_seq"] = json!(kept.len());
    assert_eq!(results, [expected]);
    let (phase, ack, stored) = lab.saved()?;
    assert_eq!((phase.as_str(), ack), ("synced", kept.len()));
    assert_eq!(stored.as_ref(), Some(&results[0]));
    assert_eq!(lab.starts(), 1);
    // The killed turn never closed its record, and recovery opened none.
    assert_eq!(lab.turns()?, 0);
    Ok(())
}

#[tokio::test]
async fn a_joined_text_row_precedes_the_provider_interruption_receipt() -> Result<()> {
    let lab = Lab::new("interrupted-fragments", Trace::default()).await?;
    lab.hub.input.add_permits(1);
    lab.hub.result.add_permits(1);
    let mut runner = lab.start(true)?;
    ensure!(timeout(LIMIT, runner.wait()).await??.success());
    let rows = lab.with(|trace| trace.rows.clone());
    check_order(&rows);
    let deltas = rows
        .iter()
        .filter(|row| row["kind"] == "delta")
        .collect::<Vec<_>>();
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0]["payload"]["text"], "firstsecond");
    let (phase, ack, saved) = lab.saved()?;
    assert_eq!((phase.as_str(), ack), ("synced", rows.len()));
    let result = saved.context("no durable completion")?;
    assert_eq!(result["outcome"], "interrupted");
    assert_eq!(result["last_seq"], ack);
    assert_eq!(lab.with(|trace| trace.results.clone()), [result]);
    Ok(())
}
