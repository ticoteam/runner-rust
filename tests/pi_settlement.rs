use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};

fn request(effects: Vec<Effect>, name: &str) -> Value {
    let [Effect::Write(frame)] = effects.as_slice() else {
        panic!("expected one {name} request, got {effects:?}");
    };
    assert_eq!(frame["type"], name);
    assert!(frame["id"].is_string());
    frame["id"].clone()
}

fn dialogs(pi: &mut Adapter) {
    for method in ["input", "select", "editor", "confirm"] {
        let dialog = json!({"type":"extension_ui_request","id":"dialog","method":method});
        assert_eq!(
            pi.receive(dialog),
            [Effect::Write(json!({
                "type":"extension_ui_response","id":"dialog","cancelled":true
            }))]
        );
    }
    let notice = json!({"type":"extension_ui_request","method":"notify","id":"notice"});
    assert!(pi.receive(notice).is_empty());
}

#[test]
fn settlement_waits_for_the_specific_clear_and_leaves_the_next_turn_alone() {
    let mut pi = Adapter::new("pi", json!({})).unwrap();
    pi.begin("first");
    let turn = pi.turn_id().unwrap().to_owned();
    let steer = request(pi.steer("later"), "steer");
    assert!(pi.steer("blocked").is_empty());
    assert!(pi.receive(json!({"type":"agent_settled"})).is_empty());
    assert!(pi.active());
    assert!(pi.steer("too late").is_empty());
    let reply = json!({"type":"response","id":steer,"success":true});
    let clear = request(pi.receive(reply.clone()), "clear_queue");
    assert_ne!(clear, steer);
    assert!(pi.receive(reply.clone()).is_empty());
    dialogs(&mut pi);
    assert!(pi.receive(json!({"type":"agent_settled"})).is_empty());
    let returned = json!({"type":"response","id":clear,"success":true,
        "data":{"steering":["later"],"followUp":[]}});
    let end = pi.receive(returned.clone());
    assert!(matches!(end.as_slice(), [
        Effect::Event(refused), Effect::Event(done), Effect::Event(idle)
    ] if refused["kind"] == "steer_refused" && done["kind"] == "turn_completed"
        && done["turn_id"] == turn && idle["state"] == "idle"));
    assert!(!pi.active());
    dialogs(&mut pi);
    assert!(!pi.active());
    pi.begin("next");
    assert!(pi.receive(reply).is_empty());
    assert!(pi.receive(returned).is_empty());
    assert!(pi.active());
    request(pi.steer("again"), "steer");
}

#[test]
fn explicit_steer_failure_is_terminal_even_if_the_turn_just_settled() {
    for settled in [false, true] {
        let mut pi = Adapter::new("pi", json!({})).unwrap();
        pi.begin("first");
        let steer = request(pi.steer("bad"), "steer");
        if settled {
            assert!(pi.receive(json!({"type":"agent_settled"})).is_empty());
        }
        let failure = pi.receive(json!({"type":"response","id":steer,
            "success":false,"error":"synthetic rejection"}));
        assert!(
            matches!(failure.as_slice(), [Effect::Event(err), Effect::Event(idle)]
            if err["kind"] == "turn_failed" && !err["limit"].as_bool().unwrap()
                && err["error"] == "pi refused the message: synthetic rejection"
                && idle["state"] == "idle")
        );
        assert!(!pi.active());
    }
}

#[test]
fn steer_failure_during_stop_does_not_swallow_the_abort() {
    let mut pi = Adapter::new("pi", json!({})).unwrap();
    pi.begin("first");
    let steer = request(pi.steer("late"), "steer");
    let clear = request(pi.interrupt(), "clear_queue");
    let rejected = json!({"type":"response","id":steer,"success":false});
    assert!(pi.receive(rejected).is_empty());
    assert!(pi.active());
    assert_eq!(
        pi.receive(json!({"type":"response","id":clear,"success":true})),
        [Effect::Write(json!({"type":"abort"}))]
    );
    let end = pi.receive(json!({"type":"agent_settled","aborted":true}));
    assert!(matches!(&end[0], Effect::Event(e) if e["status"] == "interrupted"));
}

#[test]
fn only_the_last_queue_snapshot_runs_in_order_with_all_nonempty_values() {
    let mut pi = Adapter::new("pi", json!({})).unwrap();
    pi.begin("first");
    pi.receive(json!({"type":"queue_update","followUp":["discarded"]}));
    pi.receive(
        json!({"type":"queue_update","steering":[0,"",null,"two","two"],
        "followUp":[false,{"message":"last"}]}),
    );
    let batch = pi.receive(json!({"type":"agent_settled"}));
    let [Effect::Write(clear), Effect::Write(prompt)] = batch.as_slice() else {
        panic!("expected a clear and a prompt");
    };
    assert_eq!(*clear, json!({"type":"clear_queue"}));
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(
        prompt["message"],
        "0\n\ntwo\n\ntwo\n\nfalse\n\n{\"message\":\"last\"}"
    );
    assert!(pi.active());
    pi.receive(json!({"type":"agent_settled"}));
    assert!(!pi.active());
}
