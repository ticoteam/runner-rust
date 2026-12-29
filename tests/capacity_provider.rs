use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};

fn write(batch: Vec<Effect>) -> Value {
    let [Effect::Write(frame)] = batch.as_slice() else {
        panic!("expected one request, got {batch:?}")
    };
    frame.clone()
}

fn failed(batch: Vec<Effect>) -> Value {
    let [Effect::Event(event)] = batch.as_slice() else {
        panic!("expected one failure, got {batch:?}")
    };
    assert_eq!(event["kind"], "turn_failed");
    event.clone()
}

fn open(settings: Value, prompt: &str) -> (Adapter, Value) {
    let mut adapter = Adapter::new("codex", settings).unwrap();
    let init = write(adapter.begin(prompt));
    let batch = adapter.receive(json!({"id":init["id"],"result":{}}));
    let [Effect::Write(_), Effect::Write(request)] = batch.as_slice() else {
        panic!("unexpected handshake {batch:?}")
    };
    (adapter, request.clone())
}

fn accepted(adapter: &mut Adapter, request: &Value, turn: &str) {
    let result = json!({"id":request["id"],"result":{"turn":{"id":turn}}});
    assert!(adapter.receive(result).is_empty());
    assert!(!adapter.capacity_start_pending());
    adapter.receive(json!({"method":"turn/started","params":{"threadId":"T","turn":{"id":turn}}}));
}

fn active(prompt: &str) -> (Adapter, Value) {
    let settings = json!({"model":"synthetic","reasoning_effort":"high","cwd":"work"});
    let (mut adapter, open) = open(settings, prompt);
    assert_eq!(open["method"], "thread/start");
    let request = write(adapter.receive(json!({"id":open["id"],"result":{"thread":{"id":"T"}}})));
    accepted(&mut adapter, &request, "first");
    (adapter, request)
}

fn overload(turn: &str) -> Value {
    json!({"method":"error","params":{"threadId":"T","turnId":turn,"willRetry":false,
        "error":{"message":"Busy","codexErrorInfo":"serverOverloaded"}}})
}

#[test]
fn each_retry_keeps_the_thread_and_options_but_drops_all_input() {
    let (mut adapter, first) = active("send once");
    let mut expected = first["params"].clone();
    assert_eq!(expected["input"][0]["text"], "send once");
    expected["input"] = json!([]);
    let mut turn = String::from("first");
    for retry in 1..=5 {
        let refusal = failed(adapter.receive(overload(&turn)));
        assert!(adapter.can_retry_capacity(&refusal));
        for key in ["turn_id", "thread_id", "kind", "limit", "capacity"] {
            let mut wrong = refusal.clone();
            wrong[key] = Value::Null;
            assert!(adapter.retry_capacity(&wrong).is_empty());
        }
        let next = write(adapter.retry_capacity(&refusal));
        assert_eq!(next["method"], "turn/start");
        assert_eq!(next["params"], expected);
        assert!(adapter.capacity_start_pending());
        assert!(adapter.retry_capacity(&refusal).is_empty());
        assert!(adapter.receive(overload(&turn)).is_empty());
        assert!(adapter.capacity_start_pending());
        turn = format!("retry-{retry}");
        accepted(&mut adapter, &next, &turn);
    }
    adapter.receive(json!({"method":"turn/completed","params":{"threadId":"T",
        "turn":{"id":turn,"status":"completed"}}}));
    assert!(!adapter.active());
}

#[test]
fn busy_status_and_short_delays_yield_to_plan_limits_and_resets() {
    let status = json!({"responseStreamDisconnected":{"httpStatusCode":429}});
    let check = |detail: Value, busy: bool, api_429: bool| {
        let (mut adapter, _) = active("one");
        let event = failed(adapter.receive(json!({"method":"turn/completed","params":{
            "threadId":"T","turn":{"id":"first","status":"failed","error":detail}}})));
        assert_eq!(event["limit"], true, "{event}");
        assert_eq!(event["capacity"] == true, busy, "{event}");
        assert_eq!(adapter.can_retry_capacity(&event), busy, "{event}");
        if api_429 {
            assert_eq!(event["class"], "usage_limit");
            assert_eq!(event["code"], "api_error_429");
        }
    };
    for detail in [
        json!({"message":"Busy","type":"overloaded_error"}),
        json!({"message":"Busy","error":{"type":"overloaded_error"}}),
        json!({"message":"Busy","codexErrorInfo":{"serverOverloaded":{}}}),
        json!({"message":"Busy","codexErrorInfo":{"network":{"httpStatusCode":503}}}),
    ] {
        check(detail, true, false);
    }
    for message in ["Try again in 2.5 seconds", "Model is at capacity"] {
        check(
            json!({"message":message,"codexErrorInfo":status}),
            true,
            true,
        );
    }
    for detail in [
        json!({"message":"HTTP 503 overloaded, resets at noon"}),
        json!({"message":"HTTP 503 overloaded, insufficient credits"}),
        json!({"message":"Busy","additionalDetails":"Quota exceeded. Check your plan.",
            "codexErrorInfo":"serverOverloaded"}),
    ] {
        check(detail, false, false);
    }
    for detail in [
        json!({"message":"Rate limit reached. Try again in 5 seconds.",
            "codexErrorInfo":"rateLimitExceeded"}),
        json!({"message":"Overloaded","codexErrorInfo":"usageLimitExceeded"}),
        json!({"message":"Rate limit, retry in 3s. Reset after 2h","codexErrorInfo":status}),
    ] {
        check(detail, false, true);
    }
}

#[test]
fn a_notice_control_interrupt_or_dead_host_cannot_trigger_a_retry() {
    let (mut adapter, _) = active("one");
    let mut notice = overload("first");
    notice["params"]["willRetry"] = json!(true);
    let batch = adapter.receive(notice);
    let [Effect::Event(event)] = batch.as_slice() else {
        panic!("missing notice")
    };
    assert_eq!(event["kind"], "error");
    assert!(adapter.retry_capacity(event).is_empty());
    assert!(adapter.active());
    adapter.interrupt();
    let event = failed(adapter.receive(overload("first")));
    assert!(adapter.retry_capacity(&event).is_empty());
    let (mut adapter, _) = active("/review");
    let event = failed(adapter.receive(overload("first")));
    assert!(adapter.retry_capacity(&event).is_empty());
    let (mut adapter, _) = active("one");
    let event = failed(adapter.receive(overload("first")));
    adapter.exit(1, "");
    assert!(adapter.retry_capacity(&event).is_empty());
}

#[test]
fn ambiguous_retry_starts_stay_fenced() {
    for response in [
        json!({"error":{"message":"Overloaded"}}),
        json!({"result":{}}),
        json!({"result":{"turn":{"id":"first"}}}),
        Value::Null,
    ] {
        let (mut adapter, _) = active("one");
        let event = failed(adapter.receive(overload("first")));
        let request = write(adapter.retry_capacity(&event));
        let end = if response.is_null() {
            adapter.exit(1, "")
        } else {
            let mut result = response;
            result["id"] = request["id"].clone();
            adapter.receive(result)
        };
        let rejected = failed(end);
        assert!(adapter.capacity_start_pending());
        assert!(adapter.retry_capacity(&rejected).is_empty());
        assert!(adapter.retry_capacity(&event).is_empty());
    }
}

#[test]
fn a_required_thread_cannot_be_opened_by_a_notice_or_replaced() {
    let mut adapter = Adapter::new("codex", json!({"require_existing_session":true})).unwrap();
    failed(adapter.begin("continue"));
    for response in [
        json!({"error":{"message":"No rollout found"}}),
        json!({"error":{"message":"Request refused"}}),
        json!({"result":{"thread":{"id":"other"}}}),
        json!({"result":{}}),
    ] {
        let settings = json!({"thread_id":"T","require_existing_session":true});
        let (mut adapter, request) = open(settings, "continue");
        assert_eq!(request["method"], "thread/resume");
        assert_eq!(request["params"]["threadId"], "T");
        let notice = json!({"method":"turn/started","params":{"threadId":"T","turn":{"id":"u"}}});
        assert!(adapter.receive(notice).is_empty());
        let mut result = response;
        result["id"] = request["id"].clone();
        failed(adapter.receive(result));
        assert_eq!(adapter.thread_id(), Some("T"));
        assert!(!adapter.active());
    }
}
