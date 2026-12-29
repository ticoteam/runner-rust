//! An answered Claude turn waits on background shells only for a set time.
//! Process numbers and output files are typed fixture values. Nothing here
//! inspects or signals a process.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::providers::{Adapter, Effect};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    process::Command,
    time::{Instant, advance, timeout},
};

const ANSWER: &str = "Suite running.";

fn adapter(wait: Value) -> Adapter {
    let mut a = Adapter::new("claude", json!({"background_wait_s":wait})).unwrap();
    a.begin("start");
    a
}

fn task(id: &str, kind: &str) -> Value {
    json!({"task_id":id,"task_type":kind,"description":format!("Run {id}")})
}

fn tasks(rows: &[Value]) -> Value {
    json!({"type":"system","subtype":"background_tasks_changed","tasks":rows})
}

fn result(text: &str) -> Value {
    json!({"type":"result","subtype":"success","result":text,"stop_reason":"end_turn",
        "usage":{"input_tokens":2,"output_tokens":1}})
}

/// Launch a shell with this command and tie it to its task.
fn shell(a: &mut Adapter, id: &str, command: &str) {
    a.receive(
        json!({"type":"assistant","message":{"id":format!("m-{id}"),"content":[
        {"type":"tool_use","name":"Bash","id":format!("call-{id}"),
            "input":{"command":command,"run_in_background":true}}]}}),
    );
    a.receive(
        json!({"type":"system","subtype":"task_started","task_id":id,
        "tool_use_id":format!("call-{id}"),"is_backgrounded":true}),
    );
}

/// A turn that has answered and waits on one shell.
fn waiting(wait: Value) -> Adapter {
    let mut a = adapter(wait);
    shell(&mut a, "s1", "cargo test");
    a.receive(tasks(&[task("s1", "local_bash")]));
    assert!(a.claude_wait_deadline().is_none());
    assert!(a.receive(result(ANSWER)).is_empty());
    a
}

fn remaining(a: &Adapter) -> Option<Duration> {
    a.claude_wait_deadline().map(|at| at - Instant::now())
}

fn events(batch: &[Effect]) -> Vec<&Value> {
    batch
        .iter()
        .filter_map(|effect| match effect {
            Effect::Event(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn write(batch: Vec<Effect>) -> Value {
    match batch.into_iter().next() {
        Some(Effect::Write(frame)) => frame,
        other => panic!("expected input, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn an_answered_turn_hands_over_its_shell_when_the_wait_ends() {
    let mut a = waiting(json!(30));
    advance(Duration::from_secs(29)).await;
    assert!(a.claude_wait_expired().is_none());
    // An ordinary status is not work and cannot extend the wait.
    a.receive(json!({"type":"system","subtype":"status"}));
    advance(Duration::from_secs(1)).await;
    let mut held = a.claude_wait_expired().unwrap();
    assert!(a.active());
    assert!(a.claude_wait_deadline().is_none());
    assert!(a.claude_wait_expired().is_none());
    assert_eq!(held.shells.len(), 1);
    assert!(held.shells[0].retain(4_000_000_001, "/fixture/tasks/s1.output"));
    held.status_file = Some("/fixture/status".into());

    let (batch, held) = a.claude_wait_finish(held);
    assert_eq!(batch.last(), Some(&Effect::Close));
    assert!(!batch.contains(&Effect::Terminate));
    let rows = events(&batch);
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| row["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds.join(" "),
        "diagnostic tokens message turn_completed status"
    );
    assert_eq!(
        rows[0]["background_wait"],
        json!({"waited_s":30,"commands":1,"kept":1})
    );
    assert_eq!(
        rows[0]["text"],
        "Turn ended: background wait. The answer was in and only background commands were left: Run s1."
    );
    assert_eq!(rows[1]["total"], 3);
    assert_eq!(rows[2]["text"], ANSWER);
    assert_eq!(rows[2]["final"], true);
    assert_eq!(rows[3]["status"], "completed");
    assert_eq!(rows[3]["stop_reason"], "end_turn");
    let public = serde_json::to_string(&rows).unwrap();
    for private in ["4000000001", "/fixture", "cargo test"] {
        assert!(!public.contains(private), "{private}");
    }
    assert_eq!(
        held.unwrap().record(),
        json!({"kept":[{"task_id":"s1","description":"Run s1","pid":4_000_000_001_u32,
            "output_file":"/fixture/tasks/s1.output","command":"cargo test"}],
            "status_file":"/fixture/status","stopped":[]})
    );
    assert!(!a.active());
    assert!(a.exit(0, "").is_empty());
}

#[tokio::test(start_paused = true)]
async fn model_work_and_subagents_outlast_the_wait() {
    let mut a = waiting(json!(30));
    let status = json!({"type":"system","subtype":"status"});
    let work = [
        json!({"type":"stream_event","event":{"type":"content_block_delta",
            "delta":{"type":"text_delta","text":"."}}}),
        json!({"type":"assistant","parent_tool_use_id":"child","message":{"content":[]}}),
        json!({"type":"user","message":{"content":[]}}),
        json!({"type":"system","subtype":"task_notification","task_id":"other"}),
    ];
    for frame in work {
        advance(Duration::from_secs(20)).await;
        a.receive(frame);
        assert!(a.claude_wait_deadline().is_none());
        a.receive(status.clone());
        assert_eq!(remaining(&a), Some(Duration::from_secs(30)));
    }
    // A subagent is model work, however long it takes. So is an unknown kind.
    for kind in ["local_agent", "future_kind"] {
        a.receive(tasks(&[task("s1", "local_bash"), task("a1", kind)]));
        advance(Duration::from_secs(3600)).await;
        assert!(a.claude_wait_deadline().is_none());
        assert!(a.claude_wait_expired().is_none());
    }
    a.receive(tasks(&[task("s1", "local_bash"), task("w1", "monitor")]));
    assert_eq!(remaining(&a), Some(Duration::from_secs(30)));
    assert!(a.active());
}

#[tokio::test(start_paused = true)]
async fn a_shell_that_ends_in_time_completes_the_turn_without_a_wait() {
    let mut a = waiting(json!(30));
    advance(Duration::from_secs(29)).await;
    let batch = a.receive(tasks(&[]));
    let rows = events(&batch);
    assert!(rows.iter().all(|row| row["background_wait"].is_null()));
    assert!(rows.iter().any(|row| row["kind"] == "turn_completed"));
    assert!(!batch.contains(&Effect::Close));
    advance(Duration::from_secs(1)).await;
    assert!(a.claude_wait_expired().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_restarts_the_wait_until_expiry_and_is_refused_after_it() {
    let mut a = waiting(json!(30));
    advance(Duration::from_secs(30)).await;
    // The deadline has passed, but the driver has not acted on it yet.
    let frame = write(a.steer("Also check the docs."));
    assert_eq!(frame["priority"], "next");
    assert!(a.claude_wait_expired().is_none());
    a.receive(frame);
    assert!(a.claude_wait_deadline().is_none());
    a.receive(result("Docs checked."));
    assert_eq!(remaining(&a), Some(Duration::from_secs(30)));

    advance(Duration::from_secs(30)).await;
    let held = a.claude_wait_expired().unwrap();
    assert!(a.steer("Too late.").is_empty());
    // Late output cannot replace the answer or complete the turn.
    assert!(a.receive(result("ignored")).is_empty());
    assert!(a.receive(tasks(&[])).is_empty());
    let (batch, held) = a.claude_wait_finish(held);
    assert!(held.is_some());
    let rows = events(&batch);
    assert_eq!(rows[0]["background_wait"]["kept"], 0);
    assert_eq!(rows[1]["total"], 6);
    assert_eq!(rows[2]["text"], "Docs checked.");
    assert_eq!(rows[3]["status"], "completed");
}

#[tokio::test(start_paused = true)]
async fn a_stop_or_an_exit_during_the_lookup_hands_over_no_shell() {
    for stop in [true, false] {
        let mut a = waiting(json!(30));
        advance(Duration::from_secs(30)).await;
        let mut held = a.claude_wait_expired().unwrap();
        assert!(held.shells[0].retain(7, "/fixture/tasks/s1.output"));
        if stop {
            let request = write(a.interrupt());
            assert_eq!(request["request"]["subtype"], "interrupt");
            let (batch, held) = a.claude_wait_finish(held);
            assert!(held.is_none());
            assert_eq!(batch[batch.len() - 2..], [Effect::Close, Effect::Terminate]);
            let rows = events(&batch);
            assert!(rows.iter().all(|row| row["kind"] != "diagnostic"));
            assert!(rows.iter().any(|row| row["status"] == "interrupted"));
        } else {
            let batch = a.exit(1, "");
            let rows = events(&batch);
            assert!(rows.iter().any(|row| row["text"] == ANSWER));
            assert!(rows.iter().any(|row| row["status"] == "completed"));
            let (batch, held) = a.claude_wait_finish(held);
            assert!(batch.is_empty());
            assert!(held.is_none());
        }
        assert!(!a.active());
    }
}

#[tokio::test(start_paused = true)]
async fn only_a_shell_with_its_own_output_file_is_retained() {
    let mut a = adapter(json!(1));
    a.receive(tasks(&[
        task("s1", "local_bash"),
        task("s2", "monitor"),
        json!({"task_type":"local_bash"}),
    ]));
    a.receive(result(ANSWER));
    advance(Duration::from_secs(1)).await;
    let mut held = a.claude_wait_expired().unwrap();
    assert!(!held.shells[0].retain(10, "/fixture/tasks/s2.output"));
    assert!(!held.shells[0].retain(10, "/fixture/s1.output"));
    assert!(!held.shells[2].retain(10, "/fixture/tasks/.output"));
    assert!(held.shells[1].retain(11, "/fixture/tasks/s2.output"));
    assert!(held.shells[1].retained());
    held.stopped = vec![12];
    let (batch, held) = a.claude_wait_finish(held);
    assert_eq!(
        events(&batch)[0]["background_wait"],
        json!({"waited_s":1,"commands":3,"kept":1})
    );
    let record = held.unwrap().record();
    assert_eq!(record["stopped"], json!([12]));
    assert_eq!(record["status_file"], Value::Null);
    assert_eq!(record["kept"].as_array().unwrap().len(), 1);
    assert_eq!(record["kept"][0]["task_id"], "s2");
}

#[tokio::test(start_paused = true)]
async fn only_a_plain_ci_watch_is_recorded() {
    let hidden = format!("gh run watch 5 {}&& echo done", " ".repeat(400));
    let cases = [
        ("gh pr checks 958 --watch --interval 30", json!({"pr":958})),
        ("cd /w && gh pr checks --watch 958", json!({"pr":958})),
        (
            "gh run watch 39278780247 --exit-status",
            json!({"run":39_278_780_247_u64}),
        ),
        ("gh pr checks 958", Value::Null),
        ("gh pr checks 958 --watch && gh pr merge 958", Value::Null),
        ("gh run watch 5 | tail", Value::Null),
        ("gh run watch 5; echo done", Value::Null),
        ("python3 -m pytest -q", Value::Null),
        (hidden.as_str(), Value::Null),
    ];
    for (command, expected) in cases {
        let mut a = adapter(json!(1));
        shell(&mut a, "s1", command);
        a.receive(tasks(&[task("s1", "local_bash")]));
        a.receive(result(ANSWER));
        advance(Duration::from_secs(1)).await;
        let mut held = a.claude_wait_expired().unwrap();
        assert!(held.shells[0].retain(9, "/fixture/tasks/s1.output"));
        assert_eq!(held.record()["kept"][0]["ci_watch"], expected, "{command}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_wait_defaults_to_five_minutes_and_can_be_turned_off() {
    for (setting, seconds) in [
        (Value::Null, Some(300.0)),
        (json!("soon"), Some(300.0)),
        (json!(true), Some(300.0)),
        (json!(" 2.5 "), Some(2.5)),
        (json!(0.25), Some(0.25)),
        (json!(0), None),
        (json!(-1), None),
        (json!("inf"), None),
        (json!("nan"), None),
        (json!(1e300), None),
        (json!(1e19), None),
    ] {
        let a = waiting(setting.clone());
        let expected = seconds.map(Duration::from_secs_f64);
        assert_eq!(remaining(&a), expected, "{setting}");
    }
}

#[derive(Default)]
struct Trace {
    case: &'static str,
    reports: Vec<Value>,
    claimed: bool,
    sent: bool,
    acks: Vec<String>,
    rows: Vec<Value>,
    complete: Value,
}

type Hub = Arc<Mutex<Trace>>;

async fn request(
    State(hub): State<Hub>,
    Path(path): Path<String>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    let body = body.map_or(Value::Null, |Json(value)| value);
    let operation = path.splitn(3, '/').nth(2).unwrap_or_default();
    Json(match (path.as_str(), operation) {
        ("runners/desired", _) => json!({"features":{}}),
        ("runners/heartbeat", _) => json!({"turns_at_once":1}),
        ("jobs/claim", _) if !std::mem::replace(&mut hub.claimed, true) => json!({"attempt":{
            "id":"wait","bot":"demo","lane":"main","conversation":{"id":"room"},
            "message":{"id":"wait","from_actor":"human:test","body":"Delegate this"},
            "config":{"runtime":"claude","model":"synthetic",
                "synthetic_case":hub.case,"background_wait_s":0.05},
            "lease_seconds":60
        }}),
        ("jobs/claim", _) => json!({"attempt":null}),
        (_, "start-place") => json!({"reserved":true}),
        (_, "started") => json!({"started":true}),
        (_, "renew") => json!({"lease_seconds":60}),
        (_, "inputs")
            if hub.case == "claude-background" && !std::mem::replace(&mut hub.sent, true) =>
        {
            json!({"messages":[
            {"id":"later","from_actor":"human:test","body":"continue"}]})
        }
        (_, "inputs") => json!({"messages":[]}),
        (_, "events") => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], hub.rows.len() + 1);
                hub.rows.push(row.clone());
            }
            json!({"ack_seq":hub.rows.len()})
        }
        (_, "background-done") => {
            assert_eq!(hub.complete["outcome"], "completed");
            hub.reports.push(body);
            json!({"accepted":true})
        }
        (_, "complete") => {
            assert_eq!(body["last_seq"], hub.rows.len());
            hub.complete = body;
            json!({"accepted":true})
        }
        (_, other) => {
            if other.starts_with("inputs/") {
                hub.acks.push(other.to_owned());
            }
            json!({})
        }
    })
}

/// The first input poll comes a second after the first answer, well past this
/// turn's wait. A subagent must keep the managed turn open for it anyway.
#[tokio::test]
async fn a_managed_subagent_outlasts_the_wait_and_reads_a_follow_up() -> Result<()> {
    managed("claude-background").await
}

#[tokio::test]
async fn a_managed_shell_outlives_the_turn_and_reports_once_after_acceptance() -> Result<()> {
    managed("claude-shell").await
}

#[tokio::test]
async fn unmatched_shell_is_reaped_by_handle_and_reported_exactly_once() -> Result<()> {
    managed("claude-unmatched-shell").await
}

async fn managed(case: &'static str) -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
    )?;
    let hub = Hub::default();
    hub.lock().unwrap().case = case;
    let app = Router::new()
        .route("/api/v2/{*path}", post(request).get(request))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let status = timeout(
        Duration::from_secs(30),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .arg("--config")
            .arg(&config)
            .args(["run", "--once"])
            .status(),
    )
    .await;
    server.abort();
    ensure!(status??.success(), "runner exited unsuccessfully");

    let hub = hub.lock().unwrap();
    let leftovers: Vec<_> = hub
        .rows
        .iter()
        .filter_map(|r| r["payload"].get("leftover_processes"))
        .collect();
    if case == "claude-unmatched-shell" {
        assert_eq!(hub.complete["outcome"], "completed");
        assert_eq!(hub.complete["text"], ANSWER);
        assert!(hub.reports.is_empty());
        assert_eq!(leftovers.len(), 1);
        assert_eq!(leftovers[0]["count"], 1);
        assert_eq!(
            leftovers[0]["top"][0]["command"],
            "tico-runner __synthetic background wait-for-completion"
        );
        assert!(
            hub.rows
                .iter()
                .any(|r| r["payload"]["background_wait"]["kept"] == 0)
        );
        return Ok(());
    }
    assert!(leftovers.is_empty());
    if case == "claude-shell" {
        assert!(hub.acks.is_empty());
        assert_eq!(hub.complete["outcome"], "completed");
        assert_eq!(hub.complete["text"], ANSWER);
        assert_eq!(hub.reports.len(), 1);
        let command = &hub.reports[0]["commands"][0];
        assert_eq!(command["exit"], 0);
        assert_eq!(command["killed"], false);
        assert_eq!(
            command["tail"].as_str().unwrap().trim(),
            "Synthetic command completed after the turn"
        );
        let waiting: Vec<_> = hub
            .rows
            .iter()
            .filter_map(|r| r["payload"].get("background_wait"))
            .collect();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0]["kept"], 1);
        assert!(waiting[0]["until"].is_string());
        assert!(
            !hub.rows
                .iter()
                .any(|r| r.to_string().contains("fixture-job.output"))
        );
        return Ok(());
    }
    assert_eq!(hub.acks.len(), 1);
    assert_eq!(hub.complete["outcome"], "completed", "{}", hub.complete);
    assert_eq!(hub.complete["text"], "Updated.");
    assert!(
        hub.rows
            .iter()
            .all(|row| row["payload"]["background_wait"].is_null())
    );
    let db = Connection::open_with_flags(
        root.path().join("runner-state/runner.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let ack: i64 = db.query_row("SELECT ack FROM attempts WHERE id='wait'", [], |row| {
        row.get(0)
    })?;
    assert_eq!(usize::try_from(ack)?, hub.rows.len());
    let matched: i64 = db.query_row(
        "SELECT count(*) FROM attempts WHERE id='wait' AND ack=?1",
        [i64::try_from(hub.rows.len())?],
        |row| row.get(0),
    )?;
    assert_eq!(usize::try_from(matched).context("negative count")?, 1);
    Ok(())
}
