//! Replies after an Antigravity turn, over a real loopback hub. Frames are
//! typed JSON. No test starts a process.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use runner_rust::{hub::Hub, turn::late_reply::Late};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    future::poll_fn,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    time::{advance, pause, resume, sleep, timeout},
};

const MARKER: &str = "paper-boat-canary";
const RELAY: &str = "relay-key-canary";
const SETTLE: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
struct Sent {
    path: String,
    key: String,
    body: Value,
}

#[derive(Default)]
struct Log {
    /// Status and whether the bot woke. An empty queue wakes it.
    replies: VecDeque<(u16, bool)>,
    sent: Vec<Sent>,
}

type Shared = Arc<Mutex<Log>>;

async fn receive(
    State(log): State<Shared>,
    Path((id, operation)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut log = log.lock().unwrap();
    log.sent.push(Sent {
        path: format!("{id}/{operation}"),
        key: headers["idempotency-key"].to_str().unwrap().to_owned(),
        body,
    });
    let (status, woke) = log.replies.pop_front().unwrap_or((200, true));
    let status = StatusCode::from_u16(status).unwrap();
    let answer = if status.is_success() {
        json!({"woke":woke})
    } else {
        json!({"error":{"code":"fixture","detail":"Synthetic refusal"}})
    };
    (status, Json(answer))
}

struct Lab {
    hub: Hub,
    log: Shared,
}

impl Lab {
    async fn new(replies: &[(u16, bool)]) -> Result<Self> {
        let log = Shared::default();
        log.lock().unwrap().replies.extend(replies);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let app = Router::new()
            .route("/api/v2/attempts/{id}/{operation}", post(receive))
            .with_state(log.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self { hub, log })
    }

    fn late(&self) -> Result<Late> {
        let attempt = json!({"id":"a1","config":{"env":{"SAMPLE":MARKER}}});
        Late::new(self.hub.clone(), &attempt, "main", &[RELAY.to_owned()])
    }

    fn sent(&self) -> Vec<Sent> {
        self.log.lock().unwrap().sent.clone()
    }

    fn count(&self) -> usize {
        self.log.lock().unwrap().sent.len()
    }

    /// Drive `late` until the hub has `count` reports and has answered. The
    /// clock must not be moved while a request is still open.
    async fn reports(&self, late: &mut Late, count: usize) -> Result<()> {
        drive(late, |_, _| self.count() >= count).await?;
        idle(late).await;
        Ok(())
    }
}

/// Poll as the parked reader does, collecting what it would write.
async fn drive(late: &mut Late, done: impl Fn(&Late, &[Value]) -> bool) -> Result<Vec<Value>> {
    let mut written = Vec::new();
    for _ in 0..1000 {
        if let Ok(frame) = timeout(Duration::from_millis(5), poll_fn(|cx| late.poll(cx))).await {
            written.push(frame);
        }
        if done(late, &written) {
            return Ok(written);
        }
    }
    anyhow::bail!("the expected state never came")
}

/// Move the clock without waiting. Only the time between requests is skipped.
async fn skip(time: Duration) {
    pause();
    advance(time + Duration::from_millis(5)).await;
    resume();
}

/// Poll for a moment and expect nothing to write.
async fn idle(late: &mut Late) {
    let wait = Duration::from_millis(100);
    assert!(timeout(wait, poll_fn(|cx| late.poll(cx))).await.is_err());
}

fn update(session: &str, update: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update",
        "params":{"sessionId":session,"update":update}})
}

fn say(text: &str) -> Value {
    update(
        "main",
        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}),
    )
}

fn usage() -> Value {
    update(
        "main",
        json!({"sessionUpdate":"usage_update","used":900,"size":1000}),
    )
}

fn ask(id: &str, title: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
        "sessionId":"main","toolCall":{"toolCallId":"t9","title":title},"options":[
            {"optionId":"always","kind":"allow_always","name":"Always"},
            {"optionId":"allow","kind":"allow_once","name":"Allow"},
            {"optionId":"deny","kind":"reject_once","name":"Deny"}]}})
}

fn allowed(id: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,
        "result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
}

fn cancelled(id: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
}

#[tokio::test]
async fn a_late_reply_is_reported_masked_under_its_attempt() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    // A value split between chunks is still one value.
    assert!(!late.receive(&say("Pushed with paper-boat")));
    assert!(!late.receive(&say(&format!("-canary and {RELAY}."))));
    assert!(late.receive(&ask("ask-1", &format!("Run deploy {MARKER}"))));
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    assert_eq!(
        lab.sent(),
        [Sent {
            path: "a1/late-reply".into(),
            key: "late-reply:a1".into(),
            body: json!({"text":"Pushed with [redacted] and [redacted].",
                "asked":["Run deploy [redacted]"]}),
        }]
    );
    Ok(())
}

#[tokio::test]
async fn a_finished_reply_wakes_once_and_keeps_its_process_for_that_turn() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    assert!(!late.holding());
    late.receive(&say("Tests passed."));
    late.receive(&say(" All 12."));
    late.receive(&usage());
    idle(&mut late).await;
    assert_eq!(lab.count(), 0);
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    assert_eq!(
        lab.sent()[0].body,
        json!({"text":"Tests passed. All 12.","asked":[]})
    );
    late.receive(&usage());
    skip(QUIET).await;
    idle(&mut late).await;
    assert_eq!(lab.count(), 1);
    // Later words do not extend the hold beyond 30 minutes in all.
    skip(Duration::from_secs(29 * 60)).await;
    assert!(late.holding());
    late.receive(&say("More."));
    skip(Duration::from_secs(60)).await;
    assert!(!late.holding());
    Ok(())
}

#[tokio::test]
async fn an_ask_after_the_turn_waits_for_the_next_turn_to_allow_it_once() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    late.receive(&say("Tests passed."));
    late.receive(&usage());
    assert!(late.receive(&ask("ask-1", " Push the branch ")));
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    assert_eq!(
        lab.sent()[0].body,
        json!({"text":"Tests passed.","asked":["Push the branch"]})
    );
    // Asks after the wake wait too, without a second wake.
    assert!(late.receive(&ask("ask-2", "Tag the release")));
    let mut question = ask("ask-3", "Which branch?");
    question["params"]["toolCall"]["toolCallId"] = json!("interaction_1");
    assert!(late.receive(&question));
    let mut lasting = ask("ask-4", "Always push");
    lasting["params"]["options"]
        .as_array_mut()
        .unwrap()
        .remove(1);
    assert!(late.receive(&lasting));
    skip(QUIET).await;
    idle(&mut late).await;
    assert!(late.holding());
    assert_eq!(lab.count(), 1);
    let handoff = late.finish();
    assert_eq!(
        handoff.replies,
        [
            allowed("ask-1"),
            allowed("ask-2"),
            cancelled("ask-3"),
            cancelled("ask-4")
        ]
    );
    assert_eq!(handoff.text, "");
    Ok(())
}

#[tokio::test]
async fn a_reply_still_being_spoken_holds_its_process_until_it_goes_quiet() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    late.receive(&say("  "));
    assert!(!late.holding());
    for _ in 0..8 {
        late.receive(&say("."));
        skip(QUIET - SETTLE).await;
        idle(&mut late).await;
    }
    // Past the 120 seconds an idle process is kept.
    assert!(late.holding());
    assert_eq!(lab.count(), 0);
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    assert_eq!(lab.sent()[0].body, json!({"text":"........","asked":[]}));
    Ok(())
}

#[tokio::test]
async fn words_after_an_ask_reach_the_wake_and_then_the_next_reply() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    assert!(late.receive(&ask("ask-1", "Push the branch")));
    late.receive(&say("Pushing now."));
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    assert_eq!(
        lab.sent()[0].body,
        json!({"text":"Pushing now.","asked":["Push the branch"]})
    );
    late.receive(&say(" Pushed."));
    let handoff = late.finish();
    assert_eq!(handoff.text, "Pushed.");
    assert_eq!(handoff.replies, [allowed("ask-1")]);
    Ok(())
}

#[tokio::test]
async fn when_no_one_wakes_every_ask_is_refused() -> Result<()> {
    let lab = Lab::new(&[(200, false)]).await?;
    let mut late = lab.late()?;
    assert!(late.receive(&ask("ask-1", "Push the branch")));
    assert!(late.receive(&ask("ask-2", "Tag the release")));
    skip(SETTLE).await;
    let written = drive(&mut late, |_, written| !written.is_empty()).await?;
    assert_eq!(written, [cancelled("ask-1")]);
    assert!(!late.holding());
    // The caller refuses new asks itself.
    assert!(!late.receive(&ask("ask-3", "Try again")));
    assert!(!late.holding());
    // A refusal not yet written is never turned into a grant.
    assert_eq!(late.finish().replies, [cancelled("ask-2")]);
    Ok(())
}

#[tokio::test]
async fn a_reply_cut_off_by_the_next_turn_starts_that_reply_instead() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    late.receive(&say(&format!("Tests passed with {MARKER}.\n")));
    assert!(late.receive(&ask("ask-1", "Push the branch")));
    let handoff = late.finish();
    assert_eq!(handoff.text, "Tests passed with [redacted].");
    assert_eq!(handoff.replies, [allowed("ask-1")]);
    skip(QUIET).await;
    sleep(Duration::from_millis(50)).await;
    assert_eq!(lab.count(), 0);
    Ok(())
}

#[tokio::test]
async fn an_untitled_ask_is_still_named() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    let mut missing = ask("ask-1", "");
    missing["params"]["toolCall"] = json!({"toolCallId":"t9"});
    assert!(late.receive(&missing));
    assert!(late.receive(&ask("ask-2", "  ")));
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    let name = "an action it gave no name";
    assert_eq!(lab.sent()[0].body, json!({"text":"","asked":[name, name]}));
    Ok(())
}

#[tokio::test]
async fn speaking_on_does_not_delay_the_wake_for_an_ask() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    assert!(late.receive(&ask("ask-1", "Push the branch")));
    late.receive(&say("Pushing now."));
    skip(SETTLE / 2).await;
    late.receive(&say(" Still"));
    late.receive(&usage());
    skip(SETTLE / 2).await;
    late.receive(&say(" going."));
    lab.reports(&mut late, 1).await?;
    assert_eq!(
        lab.sent()[0].body,
        json!({"text":"Pushing now. Still going.","asked":["Push the branch"]})
    );
    Ok(())
}

#[tokio::test]
async fn words_after_the_wake_are_masked_with_the_earlier_attempts_values() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    late.receive(&say("Working."));
    late.receive(&usage());
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    late.receive(&say("Pushed with paper-"));
    late.receive(&say("boat-canary."));
    assert_eq!(late.finish().text, "Pushed with [redacted].");
    Ok(())
}

#[tokio::test]
async fn a_failed_report_is_repeated_six_times_and_a_refused_one_never() -> Result<()> {
    let lab = Lab::new(&[(503, false); 6]).await?;
    let mut late = lab.late()?;
    late.receive(&say("Tests passed."));
    assert!(late.receive(&ask("ask-1", "Push the branch")));
    skip(SETTLE).await;
    for count in 1..=6 {
        lab.reports(&mut late, count).await?;
        skip(RETRY).await;
    }
    idle(&mut late).await;
    let sent = lab.sent();
    assert_eq!(sent.len(), 6);
    assert!(sent.iter().all(|one| *one == sent[0]));
    // Whether anyone woke is unknown, so the ask still waits.
    assert!(late.holding());
    assert_eq!(late.finish().replies, [allowed("ask-1")]);

    let lab = Lab::new(&[(422, false)]).await?;
    let mut late = lab.late()?;
    late.receive(&say("Tests passed."));
    late.receive(&usage());
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    skip(RETRY).await;
    idle(&mut late).await;
    assert_eq!(lab.count(), 1);
    Ok(())
}

#[tokio::test]
async fn taking_the_process_back_does_not_cancel_a_report_already_sent() -> Result<()> {
    let lab = Lab::new(&[(503, false)]).await?;
    let mut late = lab.late()?;
    late.receive(&say("Tests passed."));
    late.receive(&usage());
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    // Its words left with the wake, so the next turn must not repeat them.
    assert_eq!(late.finish().text, "");
    skip(RETRY).await;
    for _ in 0..500 {
        if lab.count() == 2 {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    let sent = lab.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    Ok(())
}

#[test]
fn a_restart_drops_the_reply_its_retries_and_its_hold() -> Result<()> {
    let runner = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    };
    let server = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let lab = server.block_on(Lab::new(&[(503, false); 6]))?;

    let first = runner()?;
    first.block_on(async {
        let mut late = lab.late()?;
        late.receive(&say("Tests passed."));
        assert!(late.receive(&ask("ask-1", "Push the branch")));
        skip(SETTLE).await;
        lab.reports(&mut late, 1).await?;
        anyhow::Ok(())
    })?;
    // The runner stops with five tries left.
    drop(first);

    runner()?.block_on(async {
        let mut late = lab.late()?;
        assert!(!late.holding());
        skip(RETRY * 6).await;
        idle(&mut late).await;
        let handoff = late.finish();
        ensure!(handoff.replies.is_empty() && handoff.text.is_empty());
        anyhow::Ok(())
    })?;
    assert_eq!(lab.count(), 1);
    Ok(())
}

#[tokio::test]
async fn limits_never_leave_part_of_a_value() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let mut late = lab.late()?;
    // Both values cross the point where the text is cut.
    late.receive(&say(&format!(
        "{}{MARKER}{}",
        "é".repeat(5995),
        "z".repeat(9000)
    )));
    assert!(late.receive(&ask("ask-0", &format!("{}{MARKER}", "é".repeat(195)))));
    for n in 1..10 {
        assert!(late.receive(&ask(&format!("ask-{n}"), "Push")));
    }
    // The hub takes ten names. The caller refuses the rest.
    assert!(!late.receive(&ask("ask-10", "Push")));
    skip(SETTLE).await;
    lab.reports(&mut late, 1).await?;
    let body = &lab.sent()[0].body;
    assert_eq!(body["text"], format!("{}[reda", "é".repeat(5995)));
    assert_eq!(body["asked"][0], format!("{}[reda", "é".repeat(195)));
    assert_eq!(body["asked"].as_array().map(Vec::len), Some(10));
    assert_eq!(late.finish().replies.len(), 10);
    Ok(())
}

#[tokio::test]
async fn other_frames_are_left_to_the_parked_reader() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    for (id, session) in [("../a1", "main"), ("", "main"), ("a1", "")] {
        assert!(Late::new(lab.hub.clone(), &json!({"id":id}), session, &[]).is_err());
    }
    let mut late = lab.late()?;
    let mut child = ask("ask-1", "Push the branch");
    child["params"]["sessionId"] = json!("child");
    let words = json!({"sessionUpdate":"agent_message_chunk","content":{"text":"Child words"}});
    let thought = json!({"sessionUpdate":"agent_thought_chunk","content":{"text":"Thinking"}});
    for frame in [
        child,
        update("child", words),
        update("main", thought),
        usage(),
        json!({"id":"form","method":"session/elicitation","params":{"sessionId":"main"}}),
        json!({"id":7,"result":{}}),
        json!(null),
    ] {
        assert!(!late.receive(&frame));
    }
    assert!(!late.holding());
    skip(QUIET).await;
    idle(&mut late).await;
    assert_eq!(lab.count(), 0);
    let handoff = late.finish();
    assert!(handoff.replies.is_empty() && handoff.text.is_empty());
    Ok(())
}
