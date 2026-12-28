use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};

fn result(usd: f64) -> Value {
    json!({"type":"result","total_cost_usd":usd,"usage":{"input_tokens":3,"output_tokens":1}})
}

fn begin(a: &mut Adapter) {
    let echo = a
        .begin("fixture")
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .unwrap();
    assert!(a.receive(echo).is_empty());
}

fn tokens(batch: Vec<Effect>) -> Value {
    let mut events = batch.into_iter().filter_map(|effect| match effect {
        Effect::Event(event) if event["kind"] == "tokens" => Some(event),
        _ => None,
    });
    let only = events.next().unwrap();
    assert!(events.next().is_none());
    only
}

fn turn(a: &mut Adapter, frame: Value) -> Value {
    begin(a);
    let event = tokens(a.receive(frame));
    assert!(!a.active());
    event
}

#[test]
fn warm_reset_prices_only_the_next_reliable_interval() {
    let mut a = Adapter::new("claude", json!({})).unwrap();
    for (reading, expected) in [
        (0.75, Some(0.75)),
        (1.0, Some(0.25)),
        (0.5, None),
        (0.625, Some(0.125)),
        (0.625 - 1e-10, Some(0.0)),
    ] {
        let event = turn(&mut a, result(reading));
        assert_eq!(event["cost_usd"], json!(expected));
        assert_eq!(event["total"], 4);
    }
    let missing = json!({"type":"result","usage":{"input_tokens":1}});
    assert_eq!(turn(&mut a, missing)["cost_usd"], Value::Null);
    assert_eq!(turn(&mut a, result(1.0))["cost_usd"], Value::Null);
    assert_eq!(turn(&mut a, result(1.5))["cost_usd"], 0.5);
}

#[test]
fn cold_resume_and_fork_have_no_assumed_starting_balance() {
    for settings in [json!({"thread_id":"old"}), json!({"fork_from":"base"})] {
        let mut a = Adapter::new("claude-code", settings).unwrap();
        begin(&mut a);
        a.receive(json!({"type":"system","subtype":"init","session_id":"demo"}));
        assert_eq!(tokens(a.receive(result(7.0)))["cost_usd"], Value::Null);
        assert_eq!(turn(&mut a, result(7.25))["cost_usd"], 0.25);
        a.exit(0, "");
        assert_eq!(turn(&mut a, result(8.0))["cost_usd"], Value::Null);
        assert_eq!(turn(&mut a, result(8.5))["cost_usd"], 0.5);
    }
}

#[test]
fn model_rollbacks_cannot_be_hidden_by_other_growth() {
    for invalid in [
        json!({"b":{"inputTokens":90}}),
        json!({"a":{"inputTokens":6},"b":{"inputTokens":90}}),
        json!({"a":{"inputTokens":10}}),
    ] {
        let mut a = Adapter::new("claude", json!({})).unwrap();
        let mut frame = result(1.0);
        frame["modelUsage"] = json!({"a":{"inputTokens":8}});
        assert_eq!(turn(&mut a, frame)["cost_usd"], 1.0);
        let mut next = result(2.0);
        next["modelUsage"] = invalid;
        let event = turn(&mut a, next);
        assert_eq!(event["cost_usd"], Value::Null);
        assert_eq!(event["total"], 4);
    }
}

#[test]
fn compact_recovers_zero_usage_from_model_growth_across_a_warm_turn() {
    let mut a = Adapter::new("claude", json!({})).unwrap();
    let mut first = result(0.5);
    first["modelUsage"] = json!({"a":{"inputTokens":3,"outputTokens":1}});
    turn(&mut a, first);
    let summary = json!({"type":"result","total_cost_usd":0.75,"usage":{"input_tokens":0},
        "modelUsage":{"a":{"inputTokens":5,"outputTokens":2,"cacheReadInputTokens":6},
                      "b":{"cacheCreationInputTokens":4,"outputTokens":7}}});
    let event = turn(&mut a, summary);
    assert_eq!(event["cost_usd"], 0.25);
    assert_eq!(
        event["usage"],
        json!({"input":12,"cached":6,"cache_write":4,"output":8,"requests":[]})
    );
}

fn background(a: &mut Adapter) {
    begin(a);
    a.receive(json!({"type":"system","subtype":"background_tasks_changed",
        "tasks":[{"task_id":"demo"}]}));
}

#[test]
fn multiple_results_accumulate_after_a_warm_start() {
    let mut a = Adapter::new("claude", json!({})).unwrap();
    turn(&mut a, result(2.0));
    background(&mut a);
    assert!(a.receive(result(2.25)).is_empty());
    a.receive(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    let event = tokens(a.receive(result(2.75)));
    assert_eq!(event["total"], 8);
    assert_eq!(event["cost_usd"], 0.75);
}

#[test]
fn empty_result_settles_only_new_requests_and_a_reset_taints_the_turn() {
    let mut a = Adapter::new("claude", json!({})).unwrap();
    background(&mut a);
    a.receive(json!({"type":"assistant","message":{"id":"one","usage":{"input_tokens":3}}}));
    assert!(a.receive(result(1.0)).is_empty());
    a.receive(json!({"type":"assistant","parent_tool_use_id":"demo",
        "message":{"id":"two","usage":{"cache_read_input_tokens":8}}}));
    a.receive(json!({"type":"stream_event","parent_tool_use_id":"demo",
        "event":{"type":"message_delta","usage":{"output_tokens":5}}}));
    let reset = json!({"type":"result","total_cost_usd":0.25});
    assert!(a.receive(reset).is_empty());
    a.receive(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    let event = tokens(a.receive(result(0.5)));
    assert_eq!(event["cost_usd"], Value::Null);
    assert_eq!(event["total"], 21);
    let requests = json!([[3, 0, 0, 1], [0, 8, 5, 0]]);
    assert_eq!(event["usage"]["requests"], requests);
    assert_eq!(turn(&mut a, result(0.75))["cost_usd"], 0.25);
}

#[test]
fn interrupted_request_invalidates_only_the_unknown_cache_split() {
    for writes in [0, 2] {
        let mut a = Adapter::new("claude", json!({})).unwrap();
        background(&mut a);
        a.receive(json!({"type":"result","total_cost_usd":1.0,"usage":{
            "cache_creation_input_tokens":7,"cache_creation":{"ephemeral_1h_input_tokens":4}}}));
        a.receive(
            json!({"type":"assistant","message":{"id":"partial","usage":{
            "cache_creation_input_tokens":writes,"output_tokens":2}}}),
        );
        let event = tokens(a.exit(1, ""));
        assert_eq!(event["cost_usd"], Value::Null);
        assert_eq!(event["usage"]["cache_write"], 7 + writes);
        let split = event["usage"].get("cache_write_1h");
        assert_eq!(split, (writes == 0).then_some(&json!(4)));
    }
}
