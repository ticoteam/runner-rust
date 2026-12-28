//! How long each request before the prompt may take, and what happens to a
//! saved conversation that is refused or never confirmed. The clock is paused.
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, advance};

const LOST: &str = "No conversation found: Antigravity could not resume the saved conversation, so this turn was not sent";
const UNCONFIRMED: &str = "No conversation found: Antigravity did not say it resumed the saved conversation, so this turn was not sent";

fn frame(batch: &[Effect]) -> &Value {
    let mut frames = batch.iter().filter_map(|effect| match effect {
        Effect::Write(frame) => Some(frame),
        _ => None,
    });
    let frame = frames.next().expect("a request");
    assert!(frames.next().is_none(), "expected one request");
    frame
}

fn failure(batch: &[Effect]) -> &Value {
    assert!(!batch.iter().any(|e| matches!(e, Effect::Write(_))));
    batch
        .iter()
        .find_map(|effect| match effect {
            Effect::Event(event) if event["kind"] == "turn_failed" => Some(event),
            _ => None,
        })
        .expect("a failed turn")
}

fn answer(a: &mut Adapter, id: u64, result: Value) -> Vec<Effect> {
    a.receive(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn refuse(a: &mut Adapter, id: u64, error: Value) -> Vec<Effect> {
    a.receive(json!({"jsonrpc":"2.0","id":id,"error":error}))
}

fn menu() -> Value {
    json!({"configOptions":[{"type":"select","id":"model","currentValue":"demo",
        "options":[{"value":"demo"}]}]})
}

fn saved(required: bool) -> Adapter {
    Adapter::new(
        "agy",
        json!({"thread_id":"saved","model":"demo","full_prompt":"everything",
            "require_existing_session":required}),
    )
    .unwrap()
}

/// Begin a turn and stop at the unanswered request 3 for the saved session.
fn open(a: &mut Adapter, method: &str) {
    assert_eq!(frame(&a.begin("short"))["method"], "initialize");
    let caps = if method == "session/resume" {
        json!({"sessionCapabilities":{"resume":{}},"loadSession":true})
    } else {
        json!({"loadSession":true})
    };
    let batch = answer(a, 1, json!({"agentCapabilities":caps}));
    assert_eq!(frame(&batch)["method"], "authenticate");
    let batch = answer(a, 2, json!({}));
    assert_eq!(frame(&batch)["method"], method);
    assert_eq!(frame(&batch)["id"], 3);
    assert_eq!(frame(&batch)["params"]["sessionId"], "saved");
}

fn due(a: &Adapter, seconds: u64) {
    assert_eq!(
        a.acp_open_deadline(),
        Some(Instant::now() + Duration::from_secs(seconds))
    );
}

async fn wait(seconds: u64) {
    advance(Duration::from_secs(seconds)).await;
}

/// The request in flight is left alone until its limit, then given up.
async fn expire(a: &mut Adapter, seconds: u64) -> Vec<Effect> {
    due(a, seconds);
    wait(seconds - 1).await;
    assert!(a.acp_open_expired().is_empty());
    due(a, 1);
    wait(1).await;
    a.acp_open_expired()
}

#[tokio::test(start_paused = true)]
async fn a_slow_load_or_resume_still_continues_the_saved_conversation() {
    for method in ["session/load", "session/resume"] {
        let mut a = saved(false);
        open(&mut a, method);
        // Longer than authenticate may take, within what a resume may.
        wait(75).await;
        assert!(a.acp_open_expired().is_empty());
        due(&a, 15);
        let batch = answer(&mut a, 3, menu());
        let prompt = frame(&batch);
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "saved");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "short");
        // The prompt has its own silence limit. The setup limit is over.
        assert!(a.acp_open_deadline().is_none());
        wait(100).await;
        assert!(a.acp_open_expired().is_empty());
        assert!(a.active() && a.confirmed());
    }
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_load_or_resume_is_replaced_once_in_the_same_process() {
    for method in ["session/load", "session/resume"] {
        let mut a = saved(false);
        open(&mut a, method);
        let batch = expire(&mut a, 90).await;
        let [Effect::Write(new)] = batch.as_slice() else {
            panic!("expected only a replacement: {batch:?}");
        };
        assert_eq!(new["method"], "session/new");
        assert_eq!(new["id"], 4);
        assert!(new["params"].get("sessionId").is_none());
        assert!(!a.confirmed());
        due(&a, 90);

        // The abandoned request can still answer or replay its history.
        assert!(answer(&mut a, 3, menu()).is_empty());
        assert!(refuse(&mut a, 3, json!({"message":"late"})).is_empty());
        let old = json!({"method":"session/update","params":{"sessionId":"saved",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"text":"old"}}}});
        assert!(a.receive(old.clone()).is_empty());

        let batch = answer(&mut a, 4, json!({"sessionId":"other"}));
        let prompt = frame(&batch);
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "other");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "everything");
        assert!(a.receive(old).is_empty());
        assert!(answer(&mut a, 3, menu()).is_empty());
        assert!(!a.confirmed());

        let done = answer(&mut a, 5, json!({"stopReason":"end_turn"}));
        assert!(done.iter().any(|e| matches!(e, Effect::Event(event)
            if event["kind"] == "turn_completed" && event["status"] == "completed")));
        assert_eq!(a.thread_id(), Some("other"));
        assert!(a.confirmed());
    }
}

#[tokio::test(start_paused = true)]
async fn a_required_conversation_is_never_replaced_and_the_next_turn_tries_it_again() {
    for method in ["session/load", "session/resume"] {
        for late in [false, true] {
            let mut a = saved(true);
            open(&mut a, method);
            let batch = if late {
                expire(&mut a, 90).await
            } else {
                refuse(&mut a, 3, json!({"code":-32603,"message":"Unavailable"}))
            };
            let error = failure(&batch);
            assert_eq!(error["error"], if late { UNCONFIRMED } else { LOST });
            assert_eq!(error["limit"], false);
            if late {
                assert!(batch.ends_with(&[Effect::Close, Effect::Terminate]));
            }
            assert!(!a.active() && a.confirmed());
            assert_eq!(a.thread_id(), Some("saved"));
            assert!(a.acp_open_deadline().is_none());
            assert!(a.acp_open_expired().is_empty());
            assert!(answer(&mut a, 3, menu()).is_empty());

            assert!(a.exit(1, "").is_empty());
            open(&mut a, method);
            due(&a, 90);
            let batch = answer(&mut a, 3, menu());
            assert_eq!(frame(&batch)["params"]["sessionId"], "saved");
        }
    }
}

#[test]
fn a_refused_conversation_is_replaced_unless_sign_in_or_google_is_the_cause() {
    // The bool is whether the refusal ends even a turn that may start over.
    for (error, stops) in [
        (json!({"code":-32000,"message":"Not signed in"}), true),
        (
            json!({"code":-32603,"message":"No browser is available here"}),
            true,
        ),
        (
            json!({"code":-32000,"message":"Authentication required",
                "data":{"detail":"dial tcp: lookup oauth2.googleapis.com: no such host"}}),
            true,
        ),
        (json!({"code":-32603,"message":"Unavailable"}), false),
        (
            json!({"code":-32603,"message":"quota exhausted: retryDelay=10s"}),
            false,
        ),
        (
            json!({"code":-32603,
                "message":"MCP server failed: dial tcp 127.0.0.1:9999: connection refused"}),
            false,
        ),
    ] {
        for required in [false, true] {
            for method in ["session/load", "session/resume"] {
                let mut a = saved(required);
                open(&mut a, method);
                let batch = refuse(&mut a, 3, error.clone());
                if stops {
                    let text = failure(&batch)["error"].as_str().unwrap();
                    let prefix = format!("Antigravity {method} failed: ");
                    assert!(text.starts_with(&prefix), "{text}");
                } else if required {
                    assert_eq!(failure(&batch)["error"], LOST);
                } else {
                    assert_eq!(frame(&batch)["method"], "session/new");
                    assert!(a.active() && !a.confirmed());
                    continue;
                }
                assert!(!a.active() && a.confirmed());
                assert_eq!(a.thread_id(), Some("saved"));
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_replacement_keeps_the_saved_conversation() {
    let mut a = saved(false);
    open(&mut a, "session/resume");
    assert_eq!(frame(&expire(&mut a, 90).await)["method"], "session/new");
    let batch = expire(&mut a, 90).await;
    assert_eq!(
        failure(&batch)["error"],
        "Antigravity did not answer session/new in time"
    );
    assert!(batch.ends_with(&[Effect::Close, Effect::Terminate]));
    assert!(answer(&mut a, 4, json!({"sessionId":"other"})).is_empty());
    assert_eq!(a.thread_id(), Some("saved"));
    assert!(a.confirmed() && !a.active());
}

#[tokio::test(start_paused = true)]
async fn replayed_history_and_agent_requests_do_not_extend_a_load() {
    let mut a = saved(false);
    open(&mut a, "session/load");
    wait(80).await;
    let history = json!({"method":"session/update","params":{"sessionId":"saved",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"text":"old"}}}});
    assert!(a.receive(history).is_empty());
    let asked = a.receive(json!({"id":"ask","method":"session/request_permission",
        "params":{"sessionId":"saved"}}));
    assert_eq!(frame(&asked)["id"], "ask");
    a.line("starting");
    due(&a, 10);
    wait(10).await;
    assert_eq!(frame(&a.acp_open_expired())["method"], "session/new");
}

#[tokio::test(start_paused = true)]
async fn every_setup_request_has_its_own_limit() {
    let steps = [
        ("initialize", 120),
        ("authenticate", 60),
        ("session/new", 90),
        ("session/set_config_option", 60),
    ];
    for (last, (method, seconds)) in steps.into_iter().enumerate() {
        let mut a = Adapter::new("agy", json!({"model":"demo"})).unwrap();
        let mut batch = a.begin("short");
        for (id, (earlier, _)) in (1..).zip(&steps[..last]) {
            assert_eq!(frame(&batch)["method"], *earlier);
            wait(5).await;
            let result = match *earlier {
                "session/new" => {
                    let mut listed = menu();
                    listed["sessionId"] = json!("new");
                    listed["configOptions"][0]["currentValue"] = json!("other");
                    listed
                }
                _ => json!({}),
            };
            batch = answer(&mut a, id, result);
        }
        assert_eq!(frame(&batch)["method"], method);
        let batch = expire(&mut a, seconds).await;
        assert_eq!(
            failure(&batch)["error"],
            format!("Antigravity did not answer {method} in time")
        );
        assert!(batch.ends_with(&[Effect::Close, Effect::Terminate]));
        assert!(!a.confirmed());
    }
}

#[tokio::test(start_paused = true)]
async fn a_stop_or_an_exit_during_setup_ends_the_wait() {
    for stopped in [false, true] {
        let mut a = saved(false);
        open(&mut a, "session/resume");
        due(&a, 90);
        if stopped {
            a.interrupt();
        } else {
            a.exit(1, "");
        }
        assert!(a.acp_open_deadline().is_none());
        wait(91).await;
        assert!(a.acp_open_expired().is_empty());
        assert_eq!(a.thread_id(), Some("saved"));
        assert!(a.confirmed());
    }
}

#[tokio::test(start_paused = true)]
async fn managed_fixture_limits_are_short_and_keep_their_order() {
    let mut a = Adapter::new(
        "agy",
        json!({"thread_id":"saved","model":"demo","synthetic_case":"acp-late-silent"}),
    )
    .unwrap();
    a.begin("short");
    due(&a, 10);
    answer(&mut a, 1, json!({"agentCapabilities":{"loadSession":true}}));
    due(&a, 2);
    answer(&mut a, 2, json!({}));
    assert_eq!(frame(&expire(&mut a, 4).await)["method"], "session/new");
    due(&a, 4);
}
