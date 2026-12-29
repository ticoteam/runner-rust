//! What counts as work, which text answers the turn, and which conversation
//! the next turn continues. All frames and the loopback hub are synthetic.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::providers::{Adapter, Effect};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, sync::Notify, time::timeout};
use uuid::Uuid;

const NOTICE: &str = "⚠ Weekly quota reached. Resets in 1h";

fn events(batch: &[Effect]) -> Vec<&Value> {
    batch
        .iter()
        .filter_map(|effect| match effect {
            Effect::Event(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn find<'a>(batch: &'a [Effect], kind: &str) -> Option<&'a Value> {
    events(batch)
        .into_iter()
        .find(|event| event["kind"] == kind)
}

fn sent<'a>(batch: &'a [Effect], method: &str) -> &'a Value {
    batch
        .iter()
        .find_map(|effect| match effect {
            Effect::Write(frame) if frame["method"] == method => Some(frame),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} request"))
}

/// A synthetic agent that resumes "saved" only when asked to.
struct Agent {
    adapter: Adapter,
    prompt: Value,
    session: String,
}

impl Agent {
    fn new(settings: Value) -> Self {
        Self {
            adapter: Adapter::new("agy", settings).unwrap(),
            prompt: Value::Null,
            session: String::new(),
        }
    }

    fn reply(&mut self, request: &Value, result: Value) -> Vec<Effect> {
        self.adapter
            .receive(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
    }

    /// Start a process and return its first session request.
    fn open(&mut self, resumes: bool) -> Value {
        let batch = self.adapter.begin("go");
        let caps = if resumes {
            json!({"sessionCapabilities":{"resume":{}}})
        } else {
            json!({})
        };
        let batch = self.reply(
            &sent(&batch, "initialize").clone(),
            json!({"agentInfo":{"version":"1.5.2"},"agentCapabilities":caps}),
        );
        let batch = self.reply(&sent(&batch, "authenticate").clone(), json!({}));
        let method = if resumes {
            "session/resume"
        } else {
            "session/new"
        };
        sent(&batch, method).clone()
    }

    fn prompted(&mut self, batch: &[Effect]) {
        self.prompt = sent(batch, "session/prompt").clone();
        self.session = self.prompt["params"]["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
    }

    fn fresh(settings: Value, session: &str) -> Self {
        let mut agent = Self::new(settings);
        agent.create(session);
        agent
    }

    fn create(&mut self, session: &str) {
        let request = self.open(false);
        let batch = self.reply(&request, json!({"sessionId":session}));
        self.prompted(&batch);
        assert_eq!(self.session, session);
    }

    fn resume(&mut self) {
        let request = self.open(true);
        assert_eq!(request["params"]["sessionId"], "saved");
        let batch = self.reply(
            &request,
            json!({"configOptions":[{"type":"select","id":"model",
            "currentValue":"demo","options":[{"value":"demo"}]}]}),
        );
        self.prompted(&batch);
        assert_eq!(self.session, "saved");
    }

    fn update(&mut self, update: Value) -> Vec<Effect> {
        self.adapter
            .receive(json!({"jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":self.session,"update":update}}))
    }

    fn chunk(&mut self, kind: &str, text: &str) -> Vec<Effect> {
        self.update(json!({"sessionUpdate":kind,"content":{"type":"text","text":text}}))
    }

    /// Send reply text and return the text of each delta it caused.
    fn say(&mut self, text: &str) -> Vec<String> {
        let batch = self.chunk("agent_message_chunk", text);
        events(&batch)
            .into_iter()
            .map(|event| {
                assert_eq!(event["kind"], "delta");
                assert_eq!(event["delta_kind"], "text");
                event["text"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    fn end(&mut self, result: Value) -> Vec<Effect> {
        let request = self.prompt.clone();
        self.reply(&request, result)
    }

    fn refuse(&mut self) -> Vec<Effect> {
        let batch = self.adapter.receive(json!({"jsonrpc":"2.0",
            "id":self.prompt["id"],"error":{"code":-32603,"message":"no"}}));
        failed(&batch);
        batch
    }

    fn answer(&mut self) -> String {
        let batch = self.end(json!({"stopReason":"end_turn"}));
        assert_eq!(
            find(&batch, "turn_completed").unwrap()["status"],
            "completed"
        );
        find(&batch, "message").unwrap()["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn holds(&self, thread: &str) {
        assert!(self.adapter.confirmed());
        assert_eq!(self.adapter.thread_id(), Some(thread));
    }
}

/// The only events are one failure and the idle state. No answer is sent.
fn failed(batch: &[Effect]) -> &Value {
    let seen = events(batch);
    assert_eq!(seen.len(), batch.len());
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0]["kind"], "turn_failed");
    assert_eq!(seen[1]["state"], "idle");
    seen[0]
}

#[test]
fn a_tool_ends_the_message_before_it_and_only_later_text_is_the_answer() {
    let mut agent = Agent::fresh(json!({}), "demo");
    assert_eq!(
        agent.say("Waiting for the tests."),
        ["Waiting for the tests."]
    );
    let batch = agent.update(json!({"sessionUpdate":"tool_call_update",
        "toolCallId":"t1","status":"completed"}));
    let tool = find(&batch, "tool").unwrap();
    assert_eq!(tool["tool"], "tool");
    assert_eq!(tool["item_id"], "t1");
    assert_eq!(tool["status"], "started");
    assert_eq!(agent.say("All tests "), ["\n\nAll tests "]);
    assert_eq!(agent.say("passed."), ["passed."]);
    assert_eq!(agent.answer(), "All tests passed.");
}

#[test]
fn a_thought_is_work_but_neither_cuts_nor_joins_the_answer() {
    let mut agent = Agent::fresh(json!({"thread_id":"saved"}), "other");
    assert!(!agent.adapter.confirmed());
    let batch = agent.chunk("agent_thought_chunk", "aside");
    let [Effect::Event(delta)] = &batch[..] else {
        panic!("expected one thought");
    };
    assert_eq!(delta["delta_kind"], "thought");
    assert_eq!(delta["text"], "aside");
    agent.holds("other");
    assert_eq!(agent.say("one "), ["one "]);
    agent.chunk("agent_thought_chunk", "another aside");
    assert_eq!(agent.say("message"), ["message"]);
    assert_eq!(agent.answer(), "one message");
}

#[test]
fn updates_without_text_prove_work_and_a_quota_notice_does_not() {
    for (update, worked) in [
        (
            json!({"sessionUpdate":"agent_message_chunk","content":{"text":""}}),
            true,
        ),
        (
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"image"}}),
            true,
        ),
        (json!({"sessionUpdate":"agent_thought_chunk"}), true),
        (json!({"sessionUpdate":"plan"}), true),
        (
            json!({"sessionUpdate":"agent_message_chunk","content":{"text":NOTICE}}),
            false,
        ),
        (json!({"sessionUpdate":"usage_update","used":4}), false),
        (json!({"sessionUpdate":"available_commands_update"}), false),
    ] {
        let mut agent = Agent::fresh(json!({"thread_id":"saved"}), "other");
        assert!(agent.update(update.clone()).is_empty());
        assert_eq!(agent.adapter.confirmed(), worked, "{update}");
        agent.refuse();
        agent.holds(if worked { "other" } else { "saved" });
    }
    // The line break after a notice still belongs to the notice.
    let mut agent = Agent::fresh(json!({"thread_id":"saved"}), "other");
    assert!(agent.say(NOTICE).is_empty());
    assert!(agent.say("\n").is_empty());
    let batch = agent.end(json!({"stopReason":"end_turn"}));
    assert_eq!(failed(&batch)["limit"], true);
    agent.holds("saved");
}

#[test]
fn a_notice_inside_a_longer_answer_is_part_of_the_answer() {
    let mut agent = Agent::fresh(json!({}), "demo");
    assert_eq!(agent.say("agy said: "), ["agy said: "]);
    assert!(agent.say(NOTICE).is_empty());
    assert_eq!(
        agent.say(" So wait two hours."),
        [NOTICE, " So wait two hours."]
    );
    assert_eq!(
        agent.answer(),
        format!("agy said: {NOTICE} So wait two hours.")
    );
}

#[test]
fn blank_text_opens_no_paragraph_and_an_empty_chunk_keeps_the_next_break() {
    let mut agent = Agent::fresh(json!({}), "demo");
    assert_eq!(agent.say("\n"), ["\n"]);
    agent.update(json!({"sessionUpdate":"tool_call","toolCallId":"a"}));
    assert_eq!(agent.say("Before"), ["Before"]);
    agent.update(json!({"sessionUpdate":"tool_call","toolCallId":"b"}));
    assert!(agent.say("").is_empty());
    assert_eq!(agent.say("After"), ["\n\nAfter"]);
    assert_eq!(agent.answer(), "After");
}

#[test]
fn text_on_both_sides_of_a_question_joins_with_one_blank_line() {
    let mut agent = Agent::fresh(json!({}), "demo");
    agent.say("Before \n");
    let batch = agent.adapter.receive(json!({"jsonrpc":"2.0","id":90,
        "method":"session/request_permission","params":{"sessionId":"demo",
        "toolCall":{"toolCallId":"interaction_1","title":"Pick one"},"options":[]}}));
    let note = find(&batch, "delta").unwrap()["text"].as_str().unwrap();
    let note = note.strip_prefix("\n\n").unwrap();
    assert!(note.contains("Pick one"));
    assert_eq!(agent.say(" after"), ["\n\nafter"]);
    assert_eq!(agent.answer(), format!("Before\n\nafter\n\n{note}"));
}

#[test]
fn a_turn_cut_short_keeps_its_partial_text_out_of_the_answer() {
    for (result, reason) in [
        (json!({"stopReason":"max_tokens"}), "output token limit"),
        (json!({"stopReason":"max_turn_requests"}), "model requests"),
        (Value::Null, "without a result"),
    ] {
        let mut agent = Agent::fresh(json!({}), "demo");
        assert_eq!(agent.say("partial"), ["partial"]);
        let batch = agent.end(result);
        let error = failed(&batch);
        assert_eq!(error["limit"], false);
        assert!(error["error"].as_str().unwrap().contains(reason));
        agent.holds("demo");
    }
}

#[test]
fn a_tool_seen_only_in_updates_is_reported_once_before_a_refusal() {
    let session = "ABCDEF01-2345-6789-ABCD-EF0123456789";
    let mut agent = Agent::fresh(json!({}), session);
    let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"t9",
        "status":"completed"});
    let first = agent.update(update.clone());
    assert_eq!(first.len(), 1);
    assert_eq!(find(&first, "tool").unwrap()["item_id"], "t9");
    assert!(agent.update(update).is_empty());
    let batch = agent.end(json!({"stopReason":"refusal"}));
    assert_eq!(failed(&batch)["limit"], true);
    // The id is opaque, so its case is kept for the next request.
    agent.holds(session);
    let next = agent.adapter.begin("next");
    assert_eq!(
        sent(&next, "session/prompt")["params"]["sessionId"],
        session
    );
}

#[test]
fn a_resumed_conversation_refused_before_work_is_kept_warm_and_cold() {
    let mut agent = Agent::new(json!({"thread_id":"saved","model":"demo"}));
    agent.resume();
    agent.refuse();
    agent.holds("saved");
    let batch = agent.adapter.begin("warm");
    agent.prompted(&batch);
    assert_eq!(agent.session, "saved");
    agent.refuse();
    agent.holds("saved");
    agent.adapter.exit(0, "");
    agent.resume();
}

#[test]
fn a_replacement_refused_before_work_gives_way_to_the_saved_conversation() {
    let mut agent = Agent::new(json!({"thread_id":"saved","model":"demo"}));
    let request = agent.open(true);
    let batch = agent
        .adapter
        .receive(json!({"jsonrpc":"2.0","id":request["id"],
        "error":{"code":-32603,"message":"Unavailable"}}));
    let request = sent(&batch, "session/new").clone();
    let batch = agent.reply(&request, json!({"sessionId":"other"}));
    agent.prompted(&batch);
    assert_eq!(agent.session, "other");
    agent.refuse();
    agent.holds("saved");
    agent.resume();
}

#[test]
fn a_new_conversation_is_continued_only_after_work_or_success() {
    let mut agent = Agent::fresh(json!({}), "first");
    agent.refuse();
    assert!(!agent.adapter.confirmed());
    // Nothing ran in the first session, so the next turn opens another.
    agent.create("second");
    agent.say("partial");
    agent.refuse();
    agent.holds("second");
    let batch = agent.adapter.begin("next");
    agent.prompted(&batch);
    assert_eq!(agent.session, "second");
    assert_eq!(agent.answer(), "");
    agent.holds("second");
}

#[test]
fn a_stopped_prompt_commits_its_conversation_only_with_a_result() {
    for (field, value, kept) in [
        ("result", json!({"stopReason":"cancelled"}), "other"),
        ("result", Value::Null, "saved"),
        ("error", json!({"code":-32603,"message":"no"}), "saved"),
    ] {
        let mut agent = Agent::fresh(json!({"thread_id":"saved"}), "other");
        let cancel = agent.adapter.interrupt();
        assert_eq!(
            sent(&cancel, "session/cancel")["params"]["sessionId"],
            "other"
        );
        let mut frame = json!({"jsonrpc":"2.0","id":agent.prompt["id"]});
        frame[field] = value;
        let batch = agent.adapter.receive(frame);
        assert!(find(&batch, "turn_failed").is_none());
        assert_eq!(
            find(&batch, "turn_completed").unwrap()["status"],
            "interrupted"
        );
        agent.holds(kept);
    }
}

#[derive(Default)]
struct Record {
    queue: VecDeque<Value>,
    hold: bool,
    started: Vec<Value>,
    deltas: Vec<String>,
    completed: Vec<Value>,
}

#[derive(Default)]
struct Hub {
    record: Mutex<Record>,
    partial: Notify,
    offered: Notify,
    release: Notify,
    completions: Mutex<Vec<(String, Vec<u8>)>>,
}

async fn handle(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    headers: axum::http::HeaderMap,
    raw: axum::body::Bytes,
) -> Json<Value> {
    let body: Value = serde_json::from_slice(&raw).unwrap();
    if path == "attempts/turn-1/complete" && hub.record.lock().unwrap().hold {
        let key = headers["idempotency-key"].to_str().unwrap().to_owned();
        let first = {
            let mut bytes = hub.completions.lock().unwrap();
            bytes.push((key, raw.to_vec()));
            bytes.len() == 1
        };
        if first {
            hub.offered.notify_one();
            hub.release.notified().await;
            // The first request was abandoned when its process died.
            return Json(json!({"accepted":false}));
        }
    }
    let mut record = hub.record.lock().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":record.queue.pop_front()}),
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => {
            record.started.push(body["thread_id"].clone());
            json!({"started":true})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "events"] => {
            let rows = body["events"].as_array().unwrap();
            for row in rows.iter().filter(|row| row["kind"] == "delta") {
                assert_eq!(row["payload"]["thread_id"], *record.started.last().unwrap());
                let text = row["payload"]["text"].as_str().unwrap();
                record.deltas.push(text.to_owned());
                if text == "Synthetic partial" {
                    hub.partial.notify_one();
                }
            }
            json!({"ack_seq":rows.last().unwrap()["seq"]})
        }
        ["attempts", _, "complete"] => {
            record.completed.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

const SEED: &str = "Seed ACP fixture";
const LOAD: &str = "Require ACP load";

/// The hub's thread and the provider conversation saved for each binding.
type Saved = Vec<(Option<String>, Option<String>)>;

fn saved(root: &std::path::Path) -> Result<Saved> {
    let db = Connection::open(root.join("runner-state/continuity.sqlite"))?;
    let mut query = db.prepare(
        "SELECT b.thread, a.conversation FROM bindings b
         LEFT JOIN acp_conversations a ON a.thread=b.thread",
    )?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Run each message in its own runner process against one private root and
/// read the saved sessions after each exit. A refusal must be last, because
/// it parks the synthetic login. The case is part of the session's identity,
/// so every message uses the same one.
async fn managed(case: &str, bodies: &[&str]) -> Result<(Record, Vec<Saved>)> {
    managed_schedule(case, bodies, true).await
}

async fn managed_schedule(
    case: &str,
    bodies: &[&str],
    replay: bool,
) -> Result<(Record, Vec<Saved>)> {
    let root = tempfile::tempdir()?;
    let hub = Arc::new(Hub::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
    )?;
    let app = Router::new()
        .route("/api/v2/{*path}", post(handle))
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
    let pairing = case.starts_with("acp-pair-");
    hub.record.lock().unwrap().hold = pairing && replay;
    let mut sessions = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        let id = format!("turn-{index}");
        let history = if pairing && index == 2 {
            json!([
                {"id":"turn-0","from_actor":"human:test","body":"Seed boundary"},
                {"id":"between","from_actor":"human:other","body":"Earlier contribution"},
                {"id":"turn-1","from_actor":"human:test","body":"Replacement boundary"},
                {"id":"after","from_actor":"human:other","body":"New contribution"}
            ])
        } else {
            json!([])
        };
        hub.record.lock().unwrap().queue.push_back(json!({
            "id":id,"lane":"main","bot":"test","lease_seconds":60,"history":history,
            "config":{"runtime":"antigravity","model":"demo",
                "reasoning_effort":"medium","synthetic_case":case},
            "message":{"id":id,"from_actor":"human:test","body":body},
            "conversation":{"id":"room"}}));
        let spawn = || {
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(root.path())
                .kill_on_drop(true)
                .arg("--config")
                .arg(&config)
                .args(["run", "--once"])
                .spawn()
        };
        let mut runner = spawn()?;
        if matches!(case, "acp-held-limit" | "acp-pair-work") && index == 1 {
            // Refuse only after the partial text has reached the hub.
            timeout(Duration::from_secs(15), hub.partial.notified()).await?;
            if pairing {
                check_pairing(root.path(), &hub, "new-provider", false)?;
            }
            for dir in fs::read_dir(root.path().join("runner-state/work"))? {
                let dir = dir?;
                ensure!(dir.file_type()?.is_dir());
                fs::write(dir.path().join(".finish-synthetic-turn"), b"")?;
            }
        }
        if pairing && replay && index == 1 {
            timeout(Duration::from_secs(15), hub.offered.notified()).await?;
            let conversation = if case == "acp-pair-refusal" {
                "old-provider"
            } else {
                "new-provider"
            };
            check_pairing(root.path(), &hub, conversation, true)?;
            runner.kill().await?;
            hub.release.notify_one();
            check_pairing(root.path(), &hub, conversation, true)?;
            runner = spawn()?;
        }
        let status = timeout(Duration::from_secs(20), runner.wait()).await??;
        ensure!(status.success(), "{case}");
        if pairing && index == 1 {
            if replay {
                let receipts = hub.completions.lock().unwrap();
                assert_eq!(receipts.len(), 2);
                assert_eq!(receipts[0].0, "complete:turn-1");
                assert_eq!(receipts[0], receipts[1]);
            }
            let db = Connection::open(root.path().join("runner-state/continuity.sqlite"))?;
            let cursor: String = db.query_row("SELECT cursor FROM bindings", [], |r| r.get(0))?;
            assert_eq!(
                cursor,
                if replay || case == "acp-pair-refusal" {
                    "turn-0"
                } else {
                    "turn-1"
                }
            );
        }
        if pairing {
            let mut prompts = 0;
            let mut requests = Vec::new();
            for home in fs::read_dir(root.path().join("runner-state/work"))? {
                for file in fs::read_dir(home?.path())? {
                    let file = file?;
                    if file.file_name() == ".acp-history" {
                        requests.push(fs::read_to_string(file.path())?);
                    }
                    if file
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".acp-prompt-")
                    {
                        prompts += 1;
                    }
                }
            }
            assert_eq!(prompts, index + 1, "replayed a provider prompt");
            if index == 2 {
                // Counts in the actual provider request, ordered by the four
                // synthetic history rows in the claim above.
                assert_eq!(requests, [if replay { "0111" } else { "0001" }]);
            }
        }
        sessions.push(saved(root.path())?);
    }
    server.abort();
    let record = std::mem::take(&mut *hub.record.lock().unwrap());
    Ok((record, sessions))
}

#[tokio::test]
async fn managed_refusals_keep_the_saved_binding_with_and_without_partial_text() -> Result<()> {
    for case in ["acp-held-limit", "acp-limited"] {
        let (record, sessions) = managed(case, &[SEED, LOAD]).await?;
        assert_eq!(record.completed.len(), 2, "{case}");
        assert_eq!(record.completed[0]["outcome"], "completed", "{case}");
        // The hub's thread is the runner's own. The fixture refuses the
        // second process unless it loads the provider's conversation.
        let thread = record.started[0].as_str().unwrap();
        Uuid::parse_str(thread)?;
        assert_eq!(record.started, [thread, thread]);
        let pair = (
            Some(thread.to_owned()),
            Some("acp-fixture-provider".to_owned()),
        );
        assert_eq!(sessions, [vec![pair.clone()], vec![pair]], "{case}");
        let last = &record.completed[1];
        assert_eq!(last["outcome"], "failed");
        assert_eq!(last["limited"], true);
        assert_eq!(last["session"]["kind"], "resumed");
        let partial = case == "acp-held-limit";
        assert_eq!(
            record.deltas.iter().any(|text| text == "Synthetic partial"),
            partial
        );
        // The hub receives partial text with a failure, never as an answer.
        let text = last["text"].as_str().unwrap();
        assert_eq!(text == "Synthetic partial", partial);
        assert!(!text.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn a_managed_first_turn_refused_before_work_saves_no_conversation() -> Result<()> {
    let (record, sessions) = managed("acp-limited", &["hello"]).await?;
    assert_eq!(record.completed.len(), 1);
    assert_eq!(record.completed[0]["outcome"], "failed");
    assert_eq!(record.completed[0]["limited"], true);
    assert!(record.deltas.is_empty());
    Uuid::parse_str(record.started[0].as_str().unwrap())?;
    assert!(
        sessions[0]
            .iter()
            .all(|(thread, conversation)| thread.is_none() && conversation.is_none())
    );
    Ok(())
}

fn check_pairing(root: &std::path::Path, hub: &Hub, expected: &str, proposed: bool) -> Result<()> {
    let first = hub.record.lock().unwrap().started[0]
        .as_str()
        .unwrap()
        .to_owned();
    let db = Connection::open(root.join("runner-state/continuity.sqlite"))?;
    let (owner, cursor, pending): (String, String, bool) = db.query_row(
        "SELECT owner,cursor,proposal IS NOT NULL FROM bindings",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(owner, "turn-1");
    assert_eq!(cursor, "turn-0");
    assert_eq!(pending, proposed);
    assert_eq!(saved(root)?, vec![(Some(first), Some(expected.into()))]);
    Ok(())
}

#[tokio::test]
async fn the_next_room_prompt_depends_on_live_acceptance_or_startup_replay() -> Result<()> {
    for replay in [false, true] {
        let (record, sessions) = managed_schedule(
            "acp-pair-work",
            &[SEED, "Replace conversation", "Read replacement"],
            replay,
        )
        .await?;
        assert_eq!(record.completed.len(), 3);
        assert!(record.completed.iter().all(|r| r["outcome"] == "completed"));
        assert_eq!(record.started.len(), 3);
        assert!(record.started.iter().all(|key| key == &record.started[0]));
        assert_eq!(sessions[1], sessions[2]);
        assert_eq!(sessions[2][0].1.as_deref(), Some("new-provider"));
    }
    Ok(())
}

#[tokio::test]
async fn replacement_work_is_durable_before_the_completion_cursor() -> Result<()> {
    for case in ["acp-pair-work", "acp-pair-success", "acp-pair-refusal"] {
        let refused = case == "acp-pair-refusal";
        let mut bodies = vec![SEED, "Replace conversation"];
        if !refused {
            bodies.push("Read replacement");
        }
        let (record, sessions) = managed(case, &bodies).await?;
        assert_eq!(record.started.len(), bodies.len());
        assert_eq!(record.completed.len(), bodies.len());
        assert_eq!(record.completed[0]["outcome"], "completed");
        assert_eq!(
            record.completed[1]["outcome"],
            if refused { "failed" } else { "completed" }
        );
        if !refused {
            assert_eq!(record.completed[2]["outcome"], "completed");
        }
        assert_eq!(
            record
                .deltas
                .iter()
                .filter(|s| s.as_str() == "Synthetic partial")
                .count(),
            usize::from(case == "acp-pair-work")
        );
        let logical = record.started[0].as_str().unwrap();
        for (i, pairs) in sessions.iter().enumerate() {
            assert_eq!(record.started[i], logical);
            let provider = if i == 0 || refused {
                "old-provider"
            } else {
                "new-provider"
            };
            assert_eq!(
                pairs,
                &vec![(Some(logical.to_owned()), Some(provider.to_owned()))]
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_slow_open_survives_the_shorter_config_window_but_silence_replaces_once() -> Result<()> {
    for (case, provider) in [
        ("acp-late-slow", "first-provider"),
        ("acp-late-silent", "replacement-provider"),
    ] {
        let (record, sessions) = managed(case, &[SEED, LOAD]).await?;
        assert_eq!(record.started.len(), 2);
        assert_eq!(record.started[0], record.started[1]);
        assert_eq!(record.deltas, ["Synthetic reply", "Synthetic reply"]);
        assert_eq!(record.completed.len(), 2);
        assert!(record.completed.iter().all(|c| c["outcome"] == "completed"));
        assert_eq!(sessions[0][0].1.as_deref(), Some("first-provider"));
        assert_eq!(sessions[1][0].1.as_deref(), Some(provider));
    }
    Ok(())
}
