//! Synthetic ACP exchanges. Each reply is delivered by request id.
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};

fn write(batch: &[Effect]) -> &Value {
    let [Effect::Write(frame)] = batch else {
        panic!("expected one client request");
    };
    frame
}

fn events(batch: Vec<Effect>) -> Vec<Value> {
    batch
        .into_iter()
        .map(|e| match e {
            Effect::Event(value) => value,
            _ => panic!("unexpected provider write"),
        })
        .collect()
}

fn open(config: Value, caps: Value) -> (Adapter, Vec<Effect>) {
    let mut a = Adapter::new("agy", config).unwrap();
    a.begin("current");
    a.receive(json!({"id":1,"result":{"agentInfo":{"version":"1.5.2"},"agentCapabilities":caps}}));
    let batch = a.receive(json!({"id":2,"result":{}}));
    (a, batch)
}

fn running(config: Value) -> Adapter {
    let (mut a, batch) = open(config, json!({}));
    assert_eq!(write(&batch)["method"], "session/new");
    let prompt = a.receive(json!({"id":3,"result":{"sessionId":"new"}}));
    assert_eq!(write(&prompt)["id"], 4);
    a
}

#[test]
fn newest_prompt_decides_in_both_orders_and_usage_is_per_turn() {
    for reverse in [false, true] {
        let mut a = running(json!({}));
        assert_eq!(write(&a.steer("more"))["id"], 5);
        let mut frames = [
            json!({"id":4,"result":{"stopReason":"refusal","usage":{
                "inputTokens":" 12 ","cachedReadTokens":-5,"outputTokens":true}}}),
            json!({"id":5,"result":{"stopReason":"end_turn","usage":{
                "inputTokens":"5","cachedReadTokens":true,"cachedWriteTokens":99,"outputTokens":2.9}}}),
        ];
        if reverse {
            frames.reverse();
        }
        let [first, last] = frames;
        assert!(a.receive(first.clone()).is_empty());
        assert!(a.receive(first).is_empty());
        assert!(a.active());
        let done = events(a.receive(last));
        assert_eq!(done.len(), 4);
        assert_eq!(done[0]["kind"], "tokens");
        assert_eq!(done[0]["usage"], json!({"input":18,"cached":1,"output":3}));
        assert_eq!(done[0]["total"], 21);
        assert_eq!(done[1]["kind"], "message");
        assert_eq!(done[2]["status"], "completed");
        assert!(a.steer("late").is_empty());
        a.begin("warm");
        let next = events(a.receive(json!({"id":6,"result":{"usage":{
            "inputTokens":false,"cachedReadTokens":"-1","outputTokens":"NaN"}}})));
        assert_eq!(next[0]["kind"], "message");
    }
}

#[test]
fn a_later_steer_supersedes_an_early_error_and_stop_discards_usage() {
    let mut a = running(json!({}));
    a.steer("second");
    let early = json!({"id":5,"error":{"message":"temporary"}});
    assert!(a.receive(early).is_empty());
    assert_eq!(write(&a.steer("third"))["id"], 6);
    assert!(
        a.receive(json!({"id":6,"result":{"stopReason":"max_tokens",
        "usage":{"outputTokens":5}}}))
            .is_empty()
    );
    let failed = events(a.receive(json!({"id":4,"result":{"usage":{"inputTokens":9}}})));
    assert_eq!(failed[0]["total"], 14);
    assert_eq!(failed[1]["kind"], "turn_failed");
    assert!(
        failed[1]["error"]
            .as_str()
            .unwrap()
            .contains("output token limit")
    );

    let mut a = running(json!({}));
    a.steer("second");
    assert!(
        a.receive(json!({"id":5,"result":{"usage":{"outputTokens":3}}}))
            .is_empty()
    );
    a.interrupt();
    let stopped = events(a.receive(json!({"id":4,"result":{}})));
    assert_eq!(stopped.len(), 2);
    assert_eq!(stopped[0]["status"], "interrupted");
}

#[test]
fn newest_rpc_error_waits_for_earlier_answers_and_exposes_only_safe_details() {
    let mut a = running(json!({}));
    a.steer("second");
    let error = json!({"message":"Refused Bearer fixture-canary",
        "data":{"reason":"QUOTA_EXHAUSTED","quotaResetDelay":"11s","detail":"hidden-field"}});
    assert!(a.receive(json!({"id":5,"error":error})).is_empty());
    let failed = events(a.receive(json!({"id":4,"result":{"usage":{"inputTokens":12}}})));
    assert_eq!(failed[0]["kind"], "turn_failed");
    assert_eq!(failed[0]["code"], "api_error_429");
    assert!(failed[0]["resets_at"].is_string());
    assert!(!failed[0].to_string().contains("hidden-field"));
    assert!(!failed[0].to_string().contains("canary"));
}

#[test]
fn only_an_optional_missing_session_may_be_replaced() {
    for required in [false, true] {
        for caps in [
            json!({"sessionCapabilities":{"resume":{}}}),
            json!({"loadSession":true}),
        ] {
            let config = json!({"thread_id":"old","require_existing_session":required,"full_prompt":"complete"});
            let (mut a, batch) = open(config, caps);
            assert_eq!(write(&batch)["params"]["sessionId"], "old");
            let missing = a.receive(json!({"id":3,"error":{"message":"unavailable"}}));
            if required {
                assert_eq!(events(missing)[0]["kind"], "turn_failed");
            } else {
                assert_eq!(write(&missing)["method"], "session/new");
                let prompt = a.receive(json!({"id":4,"result":{"sessionId":"other"}}));
                assert_eq!(write(&prompt)["params"]["prompt"][0]["text"], "complete");
                assert!(!a.confirmed());
                a.exit(1, "");
            }
            assert!(a.confirmed());
            assert_eq!(a.thread_id(), Some("old"));
        }
    }
    let (mut a, rejected) = open(
        json!({"thread_id":"old","require_existing_session":true}),
        json!({}),
    );
    assert_eq!(events(rejected)[0]["kind"], "turn_failed");
    let begin = a.begin("again");
    assert!(matches!(begin.last(), Some(Effect::Write(v)) if v["method"] == "initialize"));
}

#[test]
fn resume_never_replaces_auth_or_google_transport_failures() {
    for (error, class) in [
        (
            json!({"code":-32000,"message":"Sign in"}),
            "permission_error",
        ),
        (
            json!({"code":-32603,"message":"No browser is available here"}),
            "permission_error",
        ),
        (
            json!({"code":-32000,"message":"Authentication required",
            "data":{"detail":"token refresh failed: dial tcp fixture-canary"}}),
            "transport_error",
        ),
    ] {
        let (mut a, _) = open(json!({"thread_id":"old"}), json!({"loadSession":true}));
        let failed = events(a.receive(json!({"id":3,"error":error})));
        assert_eq!(failed[0]["class"], class);
        assert!(!failed[0].to_string().contains("canary"));
        assert_eq!(a.thread_id(), Some("old"));
        assert!(a.confirmed());
    }
}

#[test]
fn replayed_history_and_context_samples_do_not_bill_the_resumed_turn() {
    let (mut a, batch) = open(
        json!({"thread_id":"old","model":"demo"}),
        json!({"loadSession":true}),
    );
    assert_eq!(write(&batch)["method"], "session/load");
    let update = |event: Value| {
        json!({"method":"session/update",
        "params":{"sessionId":"old","update":event}})
    };
    assert!(
        a.receive(update(json!({"sessionUpdate":"agent_message_chunk",
        "content":{"text":"old reply"}})))
            .is_empty()
    );
    let prompted = a.receive(json!({"id":3,"result":{"usage":{"inputTokens":2500},
        "configOptions":[{"type":"select","id":"model","currentValue":"demo",
            "options":[{"value":"demo"}]}]}}));
    assert_eq!(write(&prompted)["method"], "session/prompt");
    assert!(
        a.receive(update(json!({"sessionUpdate":"usage_update","used":2700})))
            .is_empty()
    );
    let done = events(a.receive(json!({"id":4,"result":{"usage":{"cachedReadTokens":" 7 "}}})));
    assert_eq!(done[0]["usage"], json!({"input":7,"cached":7,"output":0}));
    assert_eq!(done[1]["text"], "");
    assert_eq!(a.thread_id(), Some("old"));
}

#[test]
fn work_or_success_commits_a_replacement_even_if_the_prior_id_was_lost() {
    for worked in [false, true] {
        let mut a = running(json!({"thread_id":"old"}));
        assert!(!a.confirmed());
        if worked {
            a.receive(
                json!({"method":"session/update","params":{"sessionId":"new",
                "update":{"sessionUpdate":"tool_call","toolCallId":"fixture"}}}),
            );
            a.receive(json!({"id":4,"error":{"message":"stopped"}}));
        } else {
            a.receive(json!({"id":4,"result":{"stopReason":"end_turn"}}));
        }
        assert!(a.confirmed());
        assert_eq!(a.thread_id(), Some("new"));
    }
}

#[test]
fn mask_complete_question_and_diagnostics_before_character_limits() {
    let marker = "fixture/marker!hidden";
    let config = json!({"env":{"TEST_TOKEN":marker}});
    let mut a = running(config.clone());
    let prefix = "問 ".repeat(244);
    let ask = a.receive(json!({"id":"ask","method":"session/elicitation",
        "params":{"message":format!("{prefix}{marker} next?")}}));
    let [Effect::Event(delta), Effect::Write(answer)] = &ask[..] else {
        panic!()
    };
    assert_eq!(answer["result"]["action"], "cancel");
    let text = delta["text"].as_str().unwrap();
    assert!(text.contains(&prefix) && text.contains("[redacted]"));
    assert!(!text.contains("fixture"));
    let result = events(a.receive(json!({"id":4,"result":{}})));
    assert_eq!(result[0]["text"], text);

    for stdout in [true, false] {
        let mut a = running(config.clone());
        let raw = format!("{}{}", "ok ".repeat(330), marker);
        if stdout {
            a.line(&raw);
        }
        let exit = events(a.exit(1, &raw));
        assert!(!exit[0].to_string().contains("fixture"));
        assert!(exit[0]["error"].as_str().unwrap().contains("[redacted]"));
    }
}
