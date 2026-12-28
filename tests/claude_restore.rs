//! Restart a missing Claude session without losing or repeating any input.
//! The managed cases need the driver and synthetic child hooks described in
//! docs/claude_restore.md. Every process and hub here is a local fixture.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    providers::{Adapter, Effect},
    state,
};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const SAVED: &str = "11111111-1111-4111-8111-111111111111";
const RESTORING: &str =
    "Saved provider session is unavailable; restoring this conversation's context.";

fn missing() -> Value {
    json!({"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,
        "errors":[format!("No conversation found with session ID: {SAVED}")],
        "usage":{"input_tokens":0,"output_tokens":0}})
}

fn resumed(extra: Value) -> Adapter {
    let mut settings = json!({"thread_id":SAVED});
    settings
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    Adapter::new("claude", settings).unwrap()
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

fn writes(batch: &[Effect]) -> Vec<&Value> {
    batch
        .iter()
        .filter_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn text(frame: &Value) -> &str {
    frame["message"]["content"][0]["text"].as_str().unwrap()
}

fn has(batch: &[Effect], kind: &str) -> bool {
    events(batch).iter().any(|event| event["kind"] == kind)
}

fn failed(batch: &[Effect], phrase: &str) {
    let rows = events(batch);
    let failures: Vec<_> = rows.iter().filter(|e| e["kind"] == "turn_failed").collect();
    assert_eq!(failures.len(), 1, "{rows:?}");
    assert!(failures[0]["error"].as_str().unwrap().contains(phrase));
}

fn target(adapter: &Adapter) -> Vec<String> {
    let args = adapter.args();
    args[args.len() - 2..].to_vec()
}

fn finish(adapter: &mut Adapter, answer: &str) -> Vec<Effect> {
    adapter.receive(json!({"type":"system","subtype":"init","session_id":SAVED}));
    adapter.receive(json!({"type":"assistant","message":{"id":"m1",
        "content":[{"type":"text","text":answer}]}}));
    adapter.receive(json!({"type":"result","subtype":"success","is_error":false,
        "result":answer,"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":2}}))
}

#[test]
fn a_missing_session_waits_for_exit_then_restarts_once_under_the_same_thread() {
    let mut old = resumed(json!({}));
    old.begin("short");
    let turn = old.turn_id().unwrap().to_owned();
    assert_eq!(target(&old), ["--resume", SAVED]);
    assert!(old.receive(missing()).is_empty());
    assert!(old.active());
    assert!(old.claude_replacement().is_none());
    // The caller still has this failure if it cannot launch the successor.
    failed(&old.exit(1, ""), "No conversation found");

    let mut next = old.claude_replacement().unwrap();
    assert_eq!(target(&next), ["--session-id", SAVED]);
    assert!(!next.confirmed());
    let batch = next.claude_restart("full history");
    assert_eq!(next.turn_id(), Some(turn.as_str()));
    assert_eq!(events(&batch).len(), 1);
    assert_eq!(events(&batch)[0]["kind"], "diagnostic");
    assert_eq!(events(&batch)[0]["text"], RESTORING);
    assert_eq!(text(writes(&batch)[0]), "full history");
    assert!(matches!(batch.last(), Some(Effect::Write(_))));
    assert!(next.claude_restart("again").is_empty());
    assert!(next.claude_requeue().is_empty());

    let done = finish(&mut next, "Recovered.");
    assert!(has(&done, "turn_completed"));
    assert!(!has(&done, "turn_failed"));
    assert!(next.confirmed());
    // A turn that has been restored does not affect the next one.
    next.begin("later");
    assert!(!next.claude_restored());
}

#[test]
fn a_second_missing_answer_and_an_unrelated_early_error_fail_the_turn() {
    let mut old = resumed(json!({}));
    old.begin("question");
    old.receive(missing());
    old.exit(1, "");
    let mut next = old.claude_replacement().unwrap();
    next.claude_restart("question");
    failed(&next.receive(missing()), "No conversation found");
    next.exit(1, "");
    assert!(next.claude_replacement().is_none());

    for saved in [false, true] {
        let mut a = if saved {
            resumed(json!({}))
        } else {
            Adapter::new("claude", json!({})).unwrap()
        };
        a.begin("question");
        let refused = json!({"type":"result","subtype":"success","is_error":true,"num_turns":0,
            "result":"Invalid API key · Please run /login"});
        failed(&a.receive(refused), "Invalid API key");
        a.exit(1, "");
        assert!(a.claude_replacement().is_none());
    }
    // A session that this turn created cannot be restored from elsewhere.
    let mut fresh = Adapter::new("claude", json!({})).unwrap();
    fresh.begin("question");
    failed(&fresh.receive(missing()), "No conversation found");
}

#[test]
fn a_required_session_fails_at_once_with_the_original_error() {
    let mut a = resumed(json!({"require_existing_session":true}));
    a.begin("Continue the interrupted work");
    a.steer("Also this");
    let batch = a.receive(missing());
    failed(&batch, "No conversation found");
    assert!(!has(&batch, "diagnostic"));
    a.exit(1, "");
    assert!(a.claude_replacement().is_none());
}

#[test]
fn follow_ups_move_behind_the_full_prompt_and_ahead_of_newer_steers() {
    let mut old = resumed(json!({}));
    old.begin("hello");
    let first = old.steer("Also the QA result.");
    assert_eq!(writes(&first)[0]["priority"], "next");
    let second = old.steer("And the notes.");
    // Reading an input is not work, even if the session was never found.
    old.receive(writes(&first)[0].clone());
    old.receive(missing());
    assert!(old.steer("Too late for this process.").is_empty());
    old.exit(1, "");

    let mut next = old.claude_replacement().unwrap();
    let mut batch = next.claude_restart("full hello");
    batch.extend(next.claude_requeue());
    assert!(next.claude_requeue().is_empty());
    batch.extend(next.steer("Then this."));
    let sent: Vec<Value> = writes(&batch).into_iter().cloned().collect();
    assert_eq!(
        sent.iter().map(text).collect::<Vec<_>>(),
        [
            "full hello",
            "Also the QA result.",
            "And the notes.",
            "Then this."
        ]
    );
    for frame in &sent[..3] {
        assert!(frame.get("priority").is_none());
    }
    assert_eq!(sent[3]["priority"], "next");
    for old in [writes(&first)[0], writes(&second)[0]] {
        assert!(sent.iter().all(|frame| frame["uuid"] != old["uuid"]));
    }
    for frame in sent {
        assert!(next.receive(frame).is_empty());
    }
    assert!(has(&finish(&mut next, "All read."), "turn_completed"));
}

#[test]
fn any_work_or_a_clean_exit_or_a_stop_prevents_the_restart() {
    let early = [
        json!({"type":"system","subtype":"init","session_id":SAVED}),
        json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}),
        json!({"type":"assistant","message":{"id":"m","content":[]}}),
        json!({"type":"result","parent_tool_use_id":"agent"}),
    ];
    for frame in early {
        let mut a = resumed(json!({}));
        a.begin("question");
        a.receive(frame.clone());
        failed(&a.receive(missing()), "No conversation found");
        assert!(a.claude_replacement().is_none(), "{frame}");

        let mut a = resumed(json!({}));
        a.begin("question");
        assert!(a.receive(missing()).is_empty());
        failed(&a.receive(frame), "No conversation found");
        a.exit(1, "");
        assert!(a.claude_replacement().is_none());
    }

    let mut a = resumed(json!({}));
    a.begin("question");
    a.receive(missing());
    failed(&a.exit(0, ""), "No conversation found");
    assert!(a.claude_replacement().is_none());

    let mut a = resumed(json!({}));
    a.begin("question");
    a.receive(missing());
    a.interrupt();
    let batch = a.exit(1, "");
    assert!(
        events(&batch)
            .iter()
            .any(|e| e["kind"] == "turn_completed" && e["status"] == "interrupted")
    );
    assert!(a.claude_replacement().is_none());
}

#[test]
fn a_child_stopped_after_its_output_closed_can_still_be_replaced() {
    for signal in [-9, -15] {
        let mut old = resumed(json!({}));
        old.begin("question");
        old.receive(missing());
        failed(&old.exit(signal, ""), "No conversation found");
        assert!(old.claude_replacement().is_some());
    }
}

#[test]
fn a_fork_with_a_missing_source_restarts_as_its_own_new_session() {
    let mut old = Adapter::new("claude", json!({"fork_from":SAVED})).unwrap();
    let own = old.thread_id().unwrap().to_owned();
    assert!(old.args().iter().any(|arg| arg == "--fork-session"));
    old.begin("question");
    assert!(old.receive(missing()).is_empty());
    old.exit(1, "");
    let next = old.claude_replacement().unwrap();
    assert_eq!(target(&next), ["--session-id", own.as_str()]);
    assert!(
        !next
            .args()
            .iter()
            .any(|arg| arg == "--fork-session" || arg == SAVED)
    );
}

#[derive(Default)]
struct Trace {
    claim: Option<Value>,
    follow_up: bool,
    rows: Vec<Value>,
    acks: Vec<String>,
    thread: Value,
    complete: Value,
    writes: Vec<usize>,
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
        ("runners/desired", _) => json!({"features":{"run_session":true,"run_notes":true}}),
        (_, "capture") => {
            assert_eq!(body["truncated"], false);
            for line in body["frames"].as_str().unwrap().lines() {
                let row: Value = serde_json::from_str(line).unwrap();
                if row["dir"] == "start" {
                    hub.writes.push(0);
                }
                if row["dir"] == "out" && row["frame"]["type"] == "user" {
                    *hub.writes.last_mut().unwrap() += 1;
                }
            }
            json!({})
        }
        ("runners/heartbeat", _) => json!({"turns_at_once":1}),
        ("jobs/claim", _) => json!({"attempt":hub.claim.take()}),
        (_, "start-place") => json!({"reserved":true}),
        (_, "started") => {
            hub.thread = body["thread_id"].clone();
            json!({"started":true})
        }
        (_, "renew") => json!({"lease_seconds":60}),
        (_, "inputs") if std::mem::take(&mut hub.follow_up) => json!({"messages":[
            {"id":"later","from_actor":"human:test","body":"Also the QA result."}]}),
        (_, "inputs") => json!({"messages":[]}),
        (_, "events") => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], hub.rows.len() + 1);
                hub.rows.push(row.clone());
            }
            json!({"ack_seq":hub.rows.len()})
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

struct Fixture {
    root: tempfile::TempDir,
    hub: Hub,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        state::write(
            &root.path().join("runner.json"),
            &json!({"synthetic":true,"capacity":1,"url":url}),
        )?;
        let hub = Hub::default();
        let app = Router::new()
            .route("/api/v2/{*path}", post(request).get(request))
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(hub.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Ok(Self { root, hub, server })
    }

    /// Each turn has its own runner, so no provider process can stay warm.
    async fn turn(&self, id: &str, body: &str, required: Option<&Value>) -> Result<()> {
        let mut claim = json!({
            "id":id,"bot":"demo","lane":"main","conversation":{"id":"room"},
            "message":{"id":id,"from_actor":"human:test","body":body},
            "history":[{"id":"seed","from_actor":"human:test","body":"Seed prior session"}],
            "config":{"runtime":"claude","model":"synthetic",
                "synthetic_case":"claude-missing-session","capture_stream":"on"},
            "_repo_rules":"Synthetic checkout policy",
            "pipeline_notes":{"pipeline":"Synthetic station policy"},
            "lease_seconds":60
        });
        if let Some(thread) = required {
            claim["continue_thread"] = thread.clone();
        }
        {
            let mut hub = self.hub.lock().unwrap();
            *hub = Trace {
                claim: Some(claim),
                follow_up: id == "next",
                ..Default::default()
            };
        }
        let status = timeout(
            Duration::from_secs(30),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(self.root.path())
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .arg("--config")
                .arg(self.root.path().join("runner.json"))
                .args(["run", "--once"])
                .status(),
        )
        .await??;
        ensure!(status.success(), "runner exited unsuccessfully");
        Ok(())
    }
}

#[tokio::test]
async fn a_managed_turn_restores_history_and_an_acknowledged_follow_up() -> Result<()> {
    let fixture = Fixture::new().await?;
    fixture.turn("seed", "Seed prior session", None).await?;
    let thread = {
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.complete["outcome"], "completed");
        hub.thread.clone()
    };
    fixture.turn("next", "Current question", None).await?;
    {
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.complete["outcome"], "completed", "{}", hub.complete);
        assert_eq!(hub.complete["text"], "Synthetic reply");
        assert_eq!(hub.thread, thread);
        assert_eq!(hub.acks.len(), 1);
        let notes = hub
            .rows
            .iter()
            .filter(|row| row["payload"]["text"] == RESTORING)
            .count();
        assert_eq!(notes, 1);
        let answers = hub
            .rows
            .iter()
            .filter(|row| row["payload"]["final"] == true)
            .count();
        assert_eq!(answers, 1);
    }
    {
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.writes, [2, 2]);
        assert_eq!(hub.complete["notes"], json!({"pipeline":"given"}));
        assert_eq!(hub.complete["session"]["why"], "not_found");
    }
    for (id, message, notes) in [
        ("again", "Confirm restored session", "given"),
        ("short", "Check subsequent resume", "held"),
    ] {
        fixture.turn(id, message, None).await?;
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.complete["outcome"], "completed");
        assert_eq!(hub.thread, thread);
        assert_eq!(hub.writes, [1]);
        assert!(hub.acks.is_empty());
        assert_eq!(hub.complete["notes"], json!({"pipeline":notes}));
    }
    Ok(())
}

#[tokio::test]
async fn a_managed_required_session_is_never_sent_to_a_replacement() -> Result<()> {
    let fixture = Fixture::new().await?;
    fixture.turn("seed", "Seed prior session", None).await?;
    let thread = fixture.hub.lock().unwrap().thread.clone();
    fixture
        .turn("next", "Continue the work", Some(&thread))
        .await?;
    {
        let hub = fixture.hub.lock().unwrap();
        assert_eq!(hub.complete["outcome"], "failed", "{}", hub.complete);
        assert!(
            hub.complete["text"]
                .as_str()
                .is_some_and(|error| error.contains("No conversation found"))
        );
        assert!(
            hub.rows
                .iter()
                .all(|row| row["payload"]["text"] != RESTORING && row["payload"]["final"] != true)
        );
    }
    assert_eq!(fixture.hub.lock().unwrap().writes, [2]);
    Ok(())
}
