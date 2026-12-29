use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use uuid::Uuid;

fn turn() -> Adapter {
    let mut a = Adapter::new("claude", json!({})).unwrap();
    a.begin("start");
    a
}

fn writes(batch: Vec<Effect>) -> Vec<Value> {
    batch
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn events(batch: Vec<Effect>) -> Vec<Value> {
    batch
        .into_iter()
        .map(|effect| {
            let Effect::Event(event) = effect else {
                panic!("unexpected provider operation");
            };
            event
        })
        .collect()
}

fn tasks(active: bool) -> Value {
    let mut tasks = vec![json!({"ambient":true}), json!({"awaited":true})];
    if active {
        tasks.push(json!({"task_id":"one","task_type":"local_agent"}));
    }
    json!({"type":"system","subtype":"background_tasks_changed","tasks":tasks})
}

fn result(text: &str) -> Value {
    json!({"type":"result","subtype":"success","result":text,"stop_reason":"end_turn",
        "usage":{"input_tokens":2,"output_tokens":1}})
}

fn completion(batch: Vec<Effect>, text: &str, tokens: u64) {
    let rows = events(batch);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["kind"], "tokens");
    assert_eq!(rows[0]["total"], tokens);
    assert_eq!(rows[1]["kind"], "message");
    assert_eq!(rows[1]["final"], true);
    assert_eq!(rows[1]["text"], text);
    assert_eq!(rows[2]["kind"], "turn_completed");
    assert_eq!(rows[2]["status"], "completed");
    assert_eq!(rows[2]["stop_reason"], "end_turn");
    assert_eq!(rows[3]["state"], "idle");
}

#[test]
fn either_the_snapshot_or_the_result_can_complete_an_answer() {
    for result_last in [true, false] {
        let mut a = turn();
        a.receive(tasks(true));
        let mut child = tasks(false);
        child["parent_tool_use_id"] = json!("agent");
        a.receive(child);
        let mut order = [tasks(false), result("answer")];
        if !result_last {
            order.reverse();
        }
        let [first, second] = order;
        assert!(a.receive(first).is_empty());
        assert!(a.active());
        completion(a.receive(second), "answer", 3);
        assert!(a.receive(tasks(false)).is_empty());
        assert!(a.receive(result("extra")).is_empty());
        assert!(a.steer("late").is_empty());
    }
}

#[test]
fn every_steer_needs_a_main_replay_then_an_answer() {
    let mut a = turn();
    a.receive(tasks(true));
    assert!(a.receive(result("draft")).is_empty());
    let one = writes(a.steer("first")).remove(0);
    let two = writes(a.steer("second")).remove(0);
    assert_eq!(one["priority"], "next");
    assert_ne!(one["uuid"], two["uuid"]);
    assert!(a.receive(two.clone()).is_empty());
    assert!(a.receive(two).is_empty());
    let mut nested = one;
    nested["parent_tool_use_id"] = json!("child");
    nested["isReplay"] = json!(true);
    a.receive(nested);
    assert!(a.receive(result("still unread")).is_empty());
    assert!(a.receive(tasks(false)).is_empty());
    assert!(a.active());
    a.receive(json!({"type":"user","isReplay":true}));
    assert!(a.active());
    completion(a.receive(result("revised")), "revised", 9);
}

#[test]
fn the_last_answer_waits_for_background_work_even_after_the_replay() {
    let mut a = turn();
    a.receive(tasks(true));
    a.receive(result("initial"));
    let steer = writes(a.steer("question")).remove(0);
    a.receive(steer);
    assert!(a.receive(result("updated")).is_empty());
    assert!(a.active());
    completion(a.receive(tasks(false)), "updated", 6);
}

#[test]
fn a_steer_moves_only_open_main_agents_and_notifications_end_them_once() {
    let mut a = turn();
    let calls = json!([
        {"type":"tool_use","name":"Task","id":"z"},
        {"type":"tool_use","name":"Bash","id":"shell"},
        {"type":"tool_use","name":"Agent","id":"a"},
        {"type":"tool_use","name":"Agent","id":"bg","input":{"run_in_background":true}}
    ]);
    a.receive(json!({"type":"assistant","message":{"content":calls}}));
    a.receive(
        json!({"type":"assistant","parent_tool_use_id":"a","message":{"content":[
        {"type":"tool_use","name":"Agent","id":"nested"}]}}),
    );
    let batch = writes(a.steer("continue"));
    assert_eq!(batch.len(), 3);
    for (frame, name) in batch.iter().zip(["a", "z"]) {
        assert_eq!(frame["type"], "control_request");
        assert!(Uuid::parse_str(frame["request_id"].as_str().unwrap()).is_ok());
        assert_eq!(
            frame["request"],
            json!({"subtype":"background_tasks","tool_use_id":name})
        );
    }
    assert_ne!(batch[0]["request_id"], batch[1]["request_id"]);
    assert_eq!(batch[2]["priority"], "next");
    a.receive(batch[2].clone());
    a.receive(tasks(true));
    for (id, update_first) in [("a", false), ("z", true)] {
        let task = format!("task-{id}");
        a.receive(
            json!({"type":"system","subtype":"task_started","task_id":task,
            "tool_use_id":id,"is_backgrounded":false}),
        );
        let update = json!({"type":"system","subtype":"task_updated","task_id":task,
            "patch":{"is_backgrounded":true}});
        let launch = json!({"type":"user","tool_use_result":{"status":"async_launched"},
            "message":{"content":[{"type":"tool_result","tool_use_id":id}]}});
        let mut order = [launch, update];
        if update_first {
            order.reverse();
        }
        let [first, second] = order;
        let moved = events(a.receive(first));
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0]["status"], "backgrounded");
        assert_eq!(moved[0]["item_id"], id);
        assert!(moved[0].get("subagent").is_none());
        assert!(a.receive(second).is_empty());
        let notice = json!({"type":"system","subtype":"task_notification","task_id":task,
            "status":"error","usage":{"tool_uses":3,"duration_ms":25}});
        let done = events(a.receive(notice.clone()));
        assert_eq!(done.len(), 2);
        assert_eq!(done[0]["item_id"], id);
        assert_eq!(done[0]["status"], "failed");
        assert_eq!(done[0]["background"], true);
        assert_eq!(done[0]["subagent"]["tool_uses"], 3);
        assert_eq!(done[0]["subagent"]["duration_ms"], 25);
        assert_eq!(done[1]["kind"], "diagnostic");
        assert_eq!(done[1]["failed_tool"]["item_id"], id);
        assert_eq!(done[1]["failed_tool"]["output_tail"], "");
        assert!(a.receive(notice).is_empty());
    }
    assert!(a.receive(result("done")).is_empty());
    completion(a.receive(tasks(false)), "done", 3);
}

#[test]
fn a_stop_owns_the_terminal_event_even_if_the_last_task_finishes() {
    for ack in [true, false] {
        let mut a = turn();
        a.receive(tasks(true));
        a.receive(result("draft"));
        let stop = writes(a.interrupt()).remove(0);
        assert_eq!(stop["request"]["subtype"], "interrupt");
        assert!(a.interrupt().is_empty());
        assert!(a.steer("late").is_empty());
        assert!(a.receive(tasks(false)).is_empty());
        assert!(a.active());
        let response = json!({"type":"control_response",
            "response":{"request_id":stop["request_id"]}});
        let rows = events(a.receive(if ack { response } else { result("ignored") }));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["kind"], "tokens");
        assert_eq!(rows[1]["status"], "interrupted");
        assert_eq!(rows[2]["state"], "idle");
        assert!(a.exit(0, "").is_empty());
    }
}

#[test]
fn a_resume_notice_cannot_answer_the_prompt_or_charge_the_turn() {
    let mut a = Adapter::new("claude", json!({"thread_id":"prior"})).unwrap();
    let prompt = writes(a.begin("new")).remove(0);
    let notice = json!({"type":"system","subtype":"task_notification","task_id":"old",
        "status":"stopped","summary":"Prior command stopped."});
    assert!(a.receive(notice).is_empty());
    let mut empty = result("");
    empty["num_turns"] = json!(0);
    assert!(a.receive(empty).is_empty());
    assert!(a.active());
    a.receive(prompt);
    completion(a.receive(result("new answer")), "new answer", 3);
}

#[test]
fn errors_and_unread_input_cannot_publish_a_held_answer() {
    for exit in [true, false] {
        let mut a = turn();
        a.receive(tasks(true));
        a.receive(result("draft"));
        a.steer("late question");
        let rows = events(if exit {
            a.exit(0, "")
        } else {
            a.receive(json!({"type":"result","is_error":true,"result":"fixture failure"}))
        });
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["kind"], "tokens");
        assert_eq!(rows[1]["kind"], "turn_failed");
        assert_eq!(rows[2]["state"], "idle");
        assert!(a.receive(tasks(false)).is_empty());
    }
}

#[test]
fn only_a_provider_notice_blocks_steers_and_model_work_reopens_input() {
    let notice = |model: &str| {
        json!({"type":"assistant","message":{"model":model,"content":[
            {"type":"text","text":"Session limit reached."}]}})
    };
    let mut a = turn();
    a.receive(notice("claude-opus"));
    let first = writes(a.steer("ordinary prose")).remove(0);
    a.receive(first);
    a.receive(notice("<synthetic>"));
    assert!(a.steer("blocked").is_empty());
    a.receive(json!({"type":"stream_event","event":{"type":"message_start"}}));
    let next = writes(a.steer("available again")).remove(0);
    a.receive(next);
    completion(a.receive(result("done")), "done", 3);
}

#[test]
fn a_notified_session_task_has_a_final_model_reply_after_the_empty_snapshot() {
    let mut a = turn();
    a.receive(tasks(true));
    assert!(a.receive(result("first")).is_empty());
    a.receive(
        json!({"type":"system","subtype":"task_notification","task_id":"one",
        "status":"completed"}),
    );
    assert!(a.receive(tasks(false)).is_empty());
    assert!(a.active());
    a.receive(json!({"type":"system","subtype":"init","session_id":"main"}));
    completion(a.receive(result("summary")), "summary", 6);
}
