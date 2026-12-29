//! A kept Claude answers this turn only after it echoes the prompt by ID, in
//! the thread's own session. The managed cases need the driver and synthetic
//! child hooks in docs/claude_echo.md. Every process and hub here is local.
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
    collections::{HashMap, VecDeque},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const SESSION: &str = "22222222-2222-4222-8222-222222222222";

fn begin(a: &mut Adapter, text: &str) -> Value {
    let mut echo = a
        .begin(text)
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .unwrap();
    echo["isReplay"] = json!(true);
    echo["session_id"] = json!(SESSION);
    echo
}

fn init(session: &str) -> Value {
    json!({"type":"system","subtype":"init","session_id":session})
}

fn result(text: &str) -> Value {
    json!({"type":"result","subtype":"success","is_error":false,"result":text,
        "stop_reason":"end_turn","usage":{"input_tokens":2,"output_tokens":1}})
}

fn answered(batch: &[Effect], text: &str) {
    let finals: Vec<_> = kinds(batch, "message")
        .into_iter()
        .filter(|event| event["final"] == true)
        .map(|event| &event["text"])
        .collect();
    assert_eq!(finals, [text]);
    assert_eq!(kinds(batch, "turn_completed").len(), 1);
}

fn kinds<'a>(batch: &'a [Effect], kind: &str) -> Vec<&'a Value> {
    batch
        .iter()
        .filter_map(|effect| match effect {
            Effect::Event(event) if event["kind"] == kind => Some(event),
            _ => None,
        })
        .collect()
}

/// A process that has answered one turn and may take another.
fn kept() -> Adapter {
    let mut a = Adapter::new("claude", json!({"thread_id":SESSION})).unwrap();
    let echo = begin(&mut a, "first");
    a.receive(init(SESSION));
    a.receive(echo);
    answered(&a.receive(result("one")), "one");
    assert_eq!(a.claude_unkept(), None);
    a
}

#[test]
fn state_reported_before_each_echo_keeps_the_process() {
    let mut a = kept();
    for text in ["second", "third"] {
        let echo = begin(&mut a, text);
        for frame in [
            json!({"type":"command_lifecycle","state":"started"}),
            json!({"type":"system","subtype":"session_state_changed","state":"running"}),
            json!({"type":"system","subtype":"hook_started","hook_name":"SessionStart"}),
        ] {
            assert!(a.receive(frame).is_empty());
        }
        let limits = json!({"type":"rate_limit_event","rate_limit_info":{
            "status":"allowed","rateLimitType":"five_hour","utilization":0.5}});
        assert_eq!(kinds(&a.receive(limits), "rate_limits").len(), 1);
        let up = a.receive(init(SESSION));
        assert_eq!(kinds(&up, "thread_confirmed")[0]["session_id"], SESSION);
        assert!(a.receive(echo).is_empty());
        answered(&a.receive(result(text)), text);
        assert_eq!(a.claude_unkept(), None, "{text}");
    }
}

#[test]
fn work_before_the_echo_is_dropped_and_the_process_is_not_kept() {
    let old = json!({"type":"user","isReplay":true,"uuid":"old","message":{"content":[]}});
    let mut nameless = old.clone();
    nameless.as_object_mut().unwrap().remove("uuid");
    for stray in [
        json!({"type":"assistant","message":{"id":"wake","content":[
            {"type":"text","text":"Woke up"}],"usage":{"input_tokens":9,"output_tokens":9}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta",
            "delta":{"type":"text_delta","text":"Woke up"}}}),
        result("Woke up"),
        json!({"type":"system","subtype":"compact_boundary"}),
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"x"}]}),
        json!({"type":"something_new"}),
        old,
        nameless,
    ] {
        let mut a = kept();
        let echo = begin(&mut a, "second");
        assert!(a.receive(stray.clone()).is_empty(), "{stray}");
        assert!(a.active());
        a.receive(echo);
        let done = a.receive(result("two"));
        answered(&done, "two");
        // Usage before the echo belongs to no turn either.
        assert_eq!(kinds(&done, "tokens")[0]["total"], 3, "{stray}");
        assert_eq!(a.claude_unkept(), Some("unattributed_output"), "{stray}");
    }
}

#[test]
fn only_the_main_replay_of_the_written_id_is_an_echo() {
    let mut a = kept();
    let echo = begin(&mut a, "second");
    let mut nested = echo.clone();
    nested["parent_tool_use_id"] = json!("child");
    let mut plain = echo.clone();
    plain["isReplay"] = json!(false);
    let mut wrong = echo.clone();
    wrong["uuid"] = json!("not-the-id");
    for frame in [nested, plain, wrong] {
        a.receive(frame);
        assert!(a.receive(result("not yet")).is_empty());
        assert!(a.active());
    }
    a.receive(echo);
    answered(&a.receive(result("two")), "two");
}

#[test]
fn a_first_turn_echoed_without_its_id_completes_but_is_not_kept() {
    for uuid in [Value::Null, json!("another")] {
        let mut a = Adapter::new("claude", json!({})).unwrap();
        let mut echo = begin(&mut a, "bare");
        echo["uuid"] = uuid;
        a.receive(echo);
        answered(&a.receive(result("one")), "one");
        assert_eq!(a.claude_unkept(), Some("prompt_not_echoed"));
    }
    // No echo at all is the same.
    let mut a = Adapter::new("claude", json!({})).unwrap();
    begin(&mut a, "silent");
    answered(&a.receive(result("one")), "one");
    assert_eq!(a.claude_unkept(), Some("prompt_not_echoed"));
}

#[test]
fn another_session_before_or_in_the_echo_fails_the_turn_and_stops_claude() {
    for in_echo in [false, true] {
        let mut a = kept();
        let mut frame = begin(&mut a, "second");
        if in_echo {
            frame["session_id"] = json!("another");
        } else {
            frame = init("another");
        }
        let batch = a.receive(frame);
        assert_eq!(batch[..2], [Effect::Close, Effect::Terminate]);
        let failed = kinds(&batch, "turn_failed");
        assert_eq!(failed.len(), 1);
        let error = failed[0]["error"].as_str().unwrap();
        assert!(error.contains("another session (another)"), "{error}");
        assert_eq!(failed[0]["limit"], false);
        assert!(kinds(&batch, "thread_confirmed").is_empty());
        assert!(kinds(&batch, "message").is_empty());
        assert!(!a.active());
        assert_eq!(a.claude_unkept(), Some("closed"));
        // The thread still resumes its own conversation.
        assert_eq!(a.thread_id(), Some(SESSION));
        assert!(a.receive(result("elsewhere")).is_empty());
    }
}

#[test]
fn a_frame_that_names_no_session_is_not_another_session() {
    let mut a = kept();
    let mut echo = begin(&mut a, "second");
    let up = a.receive(json!({"type":"system","subtype":"init"}));
    assert_eq!(kinds(&up, "thread_confirmed")[0]["session_id"], SESSION);
    echo.as_object_mut().unwrap().remove("session_id");
    assert!(a.receive(echo).is_empty());
    answered(&a.receive(result("two")), "two");
    assert_eq!(a.thread_id(), Some(SESSION));
    assert_eq!(a.claude_unkept(), None);
}

#[test]
fn a_new_process_may_name_its_own_session() {
    let mut a = Adapter::new("claude", json!({"thread_id":"old"})).unwrap();
    let echo = begin(&mut a, "first");
    let up = a.receive(init(SESSION));
    assert_eq!(kinds(&up, "thread_confirmed").len(), 1);
    a.receive(echo);
    answered(&a.receive(result("one")), "one");
    assert_eq!(a.thread_id(), Some(SESSION));
    // Later turns are held to the name it gave.
    let echo = begin(&mut a, "second");
    assert_eq!(a.receive(init(SESSION)).len(), 1);
    a.receive(echo);
    answered(&a.receive(result("two")), "two");
}

#[test]
fn a_kept_process_that_dies_before_its_echo_fails_without_a_replacement() {
    for code in [0, 1] {
        let mut a = kept();
        begin(&mut a, "second");
        let batch = a.exit(code, "");
        assert_eq!(kinds(&batch, "turn_failed").len(), 1);
        assert!(!batch.iter().any(|e| matches!(e, Effect::Write(_))));
        assert!(a.claude_replacement().is_none());
        assert_eq!(a.claude_unkept(), Some("closed"));
    }
}

#[derive(Default)]
struct Trace {
    claims: VecDeque<Value>,
    rows: HashMap<String, Vec<Value>>,
    threads: Vec<Value>,
    writes: HashMap<String, usize>,
    complete: HashMap<String, Value>,
}

type Hub = Arc<Mutex<Trace>>;

async fn request(
    State(hub): State<Hub>,
    Path(path): Path<String>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    let body = body.map_or(Value::Null, |Json(value)| value);
    let mut parts = path.splitn(3, '/').skip(1);
    let id = parts.next().unwrap_or_default().to_owned();
    let operation = parts.next().unwrap_or_default();
    Json(match (path.as_str(), operation) {
        ("runners/desired", _) => json!({"features":{"run_session":true,"run_timings":true}}),
        ("runners/heartbeat", _) => json!({"turns_at_once":1}),
        ("jobs/claim", _) => json!({"attempt":hub.claims.pop_front()}),
        (_, "start-place") => json!({"reserved":true}),
        (_, "started") => {
            hub.threads.push(body["thread_id"].clone());
            json!({"started":true})
        }
        (_, "renew") => json!({"lease_seconds":60}),
        (_, "inputs") => json!({"messages":[]}),
        (_, "capture") => {
            let sent = body["frames"]
                .as_str()
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .filter(|row| row["dir"] == "out" && row["frame"]["type"] == "user")
                .count();
            hub.writes.insert(id, sent);
            json!({})
        }
        (_, "events") => {
            let rows = hub.rows.entry(id).or_default();
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], rows.len() + 1);
                rows.push(row.clone());
            }
            json!({"ack_seq":rows.len()})
        }
        (_, "complete") => {
            hub.complete.insert(id, body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

/// Run each message in order through one runner and one conversation.
async fn conversation(words: &[&str]) -> Result<Trace> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    state::write(
        &root.path().join("runner.json"),
        &json!({"synthetic":true,"capacity":1,"url":url}),
    )?;
    let hub = Hub::default();
    hub.lock().unwrap().claims = words
        .iter()
        .map(|word| {
            json!({"id":word,"bot":"demo","lane":"main","conversation":{"id":"room"},
                "message":{"id":format!("message-{word}"),"from_actor":"human:test","body":word},
                "config":{"runtime":"claude","model":"synthetic",
                    "synthetic_case":"claude-echo","capture_stream":"on"},
                "lease_seconds":60})
        })
        .collect();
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
            .arg(root.path().join("runner.json"))
            .args(["run", "--once"])
            .status(),
    )
    .await;
    server.abort();
    ensure!(status??.success(), "runner exited unsuccessfully");
    Ok(std::mem::take(&mut *hub.lock().unwrap()))
}

impl Trace {
    /// The child numbers the prompts it has read. A reply of 1 can only come
    /// from a new process, independently of what the runner reports.
    fn completed(&self, word: &str, warm: bool, round: u32) {
        let done = &self.complete[word];
        let text = format!("Said {round}: {word}");
        assert_eq!(done["outcome"], "completed", "{done}");
        assert_eq!(done["text"], text);
        assert_eq!(done["timings"]["warm"], warm, "{word}");
        let finals: Vec<_> = self.rows[word]
            .iter()
            .filter(|row| row["payload"]["final"] == true)
            .map(|row| &row["payload"]["text"])
            .collect();
        assert_eq!(finals, [&text]);
        assert_eq!(self.writes[word], 1);
    }

    fn failed(&self, word: &str) -> &str {
        let done = &self.complete[word];
        assert_eq!(done["outcome"], "failed", "{done}");
        assert_eq!(done["timings"]["warm"], true, "{word}");
        assert!(
            self.rows
                .get(word)
                .into_iter()
                .flatten()
                .all(|row| row["payload"]["final"] != true)
        );
        // The message went to the process once and was never sent again.
        assert_eq!(self.writes[word], 1);
        done["text"].as_str().unwrap()
    }

    fn one_thread(&self) {
        assert!(self.threads[0].is_string());
        assert!(self.threads.iter().all(|id| *id == self.threads[0]));
    }
}

#[tokio::test]
async fn a_managed_claude_that_echoes_each_prompt_serves_every_turn() -> Result<()> {
    let ran = conversation(&["first", "second", "third"]).await?;
    ran.completed("first", false, 1);
    ran.completed("second", true, 2);
    ran.completed("third", true, 3);
    ran.one_thread();
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_that_spoke_before_its_echo_is_replaced_after_the_turn() -> Result<()> {
    for word in ["late", "stale"] {
        let ran = conversation(&["first", word, "third"]).await?;
        ran.completed(word, true, 2);
        let rows = serde_json::to_string(&ran.rows[word])?;
        assert!(!rows.contains("Unasked"), "{rows}");
        ran.completed("third", false, 1);
        ran.one_thread();
    }
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_that_echoes_without_the_id_is_replaced_after_the_turn() -> Result<()> {
    let ran = conversation(&["bare", "second"]).await?;
    ran.completed("bare", false, 1);
    ran.completed("second", false, 1);
    ran.one_thread();
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_in_another_session_fails_the_turn_and_the_next_resumes() -> Result<()> {
    for word in ["other", "elsewhere"] {
        let ran = conversation(&["first", word, "third"]).await?;
        let error = ran.failed(word);
        assert!(error.contains("went on in another session"), "{error}");
        ran.completed("third", false, 1);
        ran.one_thread();
    }
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_that_dies_on_a_prompt_never_gets_it_again() -> Result<()> {
    let ran = conversation(&["eat", "second", "third"]).await?;
    ran.completed("eat", false, 1);
    ran.failed("second");
    ran.completed("third", false, 1);
    ran.one_thread();
    Ok(())
}
