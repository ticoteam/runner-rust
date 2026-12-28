use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use std::time::Duration;

fn turn() -> Adapter {
    let mut adapter = Adapter::new("claude", json!({})).unwrap();
    adapter.begin("Synthetic turn");
    adapter
}

fn receive(adapter: &mut Adapter, frame: Value) -> Vec<Value> {
    adapter
        .receive(frame)
        .into_iter()
        .map(|effect| {
            let Effect::Event(event) = effect else {
                panic!("unexpected provider operation");
            };
            assert!(!event.to_string().contains("HIDDEN"));
            event
        })
        .collect()
}

fn stream(event: Value) -> Value {
    json!({"type":"stream_event","event":event})
}

fn assistant(id: &str, model: &str, content: Value) -> Value {
    json!({"type":"assistant","message":{"id":id,"model":model,"content":content}})
}

fn call(id: &str, name: &str, input: Value) -> Value {
    json!({"type":"tool_use","id":id,"name":name,"input":input})
}

fn start(id: &str, name: &str) -> Value {
    stream(json!({"type":"content_block_start",
        "content_block":call(id, name, json!({"path":"HIDDEN"}))}))
}

fn result(id: &str) -> Value {
    json!({"type":"user","message":{"content":[
        {"type":"tool_result","tool_use_id":id,"content":"HIDDEN"}]}})
}

#[test]
fn streamed_call_can_gain_a_label_once_and_never_reopen() {
    let mut adapter = turn();
    let first = receive(&mut adapter, start("file", "Write"));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["kind"], "tool");
    assert_eq!(first[0]["status"], "started");
    assert_eq!(first[0]["summary"], "");
    assert_eq!(first[0]["item_id"], "file");
    assert!(receive(&mut adapter, start("file", "Write")).is_empty());
    let fragment = stream(json!({"type":"content_block_delta",
        "delta":{"type":"input_json_delta","partial_json":"HIDDEN"}}));
    assert!(receive(&mut adapter, fragment).is_empty());

    let write = call(
        "file",
        "Write",
        json!({"file_path":"plan.txt","content":"HIDDEN"}),
    );
    let whole = assistant("a", "claude-opus-5-2", json!([write]));
    let labeled = receive(&mut adapter, whole.clone());
    assert_eq!(labeled.len(), 1);
    assert_eq!(labeled[0]["summary"], "plan.txt");
    assert_eq!(labeled[0]["item_id"], "file");
    assert!(receive(&mut adapter, whole.clone()).is_empty());
    let completion = receive(&mut adapter, result("file"));
    assert_eq!(completion[0]["status"], "completed");
    assert!(receive(&mut adapter, whole).is_empty());

    receive(&mut adapter, start("short", "Read"));
    assert_eq!(receive(&mut adapter, result("short")).len(), 1);
    let late = call("short", "Read", json!({"path":"HIDDEN"}));
    let late_frame = assistant("b", "claude-sonnet-5-2", json!([late]));
    assert!(receive(&mut adapter, late_frame).is_empty());
}

#[test]
fn child_calls_keep_their_parent_and_only_report_visible_changes() {
    let mut adapter = turn();
    let child = |mut frame: Value| {
        frame["parent_tool_use_id"] = json!("worker");
        frame
    };
    let name = "mcp__sample__lookup";
    let first = receive(&mut adapter, child(start("one", name)));
    assert_eq!(first[0]["parent_id"], "worker");
    assert_eq!(first[0]["summary"], "");
    let lookup = call("one", name, json!({"command":"HIDDEN","path":"HIDDEN"}));
    let full = child(assistant("c", "claude-opus-6", json!([lookup])));
    assert!(receive(&mut adapter, full).is_empty());
    let done = receive(&mut adapter, child(result("one")));
    assert_eq!(done[0]["parent_id"], "worker");
    assert_eq!(done[0]["status"], "completed");

    receive(&mut adapter, child(start("two", name)));
    let task = call("two", name, json!({"run_in_background":true}));
    let full = child(assistant("d", "claude-opus-6", json!([task])));
    let background = receive(&mut adapter, full.clone());
    assert_eq!(background.len(), 1);
    assert_eq!(background[0]["background"], true);
    assert!(receive(&mut adapter, full).is_empty());
    assert!(receive(&mut adapter, child(result("two"))).is_empty());
    let notice = json!({"type":"system","subtype":"task_notification",
        "tool_use_id":"two","status":"completed"});
    let completion = receive(&mut adapter, child(notice));
    assert_eq!(completion[0]["background"], true);
}

#[test]
fn input_dependent_tools_wait_and_skill_arguments_stay_private() {
    let mut adapter = turn();
    for name in ["Bash", "Agent", "Task", "Monitor", "Skill", ""] {
        assert!(receive(&mut adapter, start(name, name)).is_empty());
    }
    let calls = json!([
        call("Bash", "Bash", json!({"command":"gh pr merge 72"})),
        call("Monitor", "Monitor", json!({})),
        call(
            "Skill",
            "Skill",
            json!({"skill":"brief.v2","args":"HIDDEN","path":"HIDDEN"})
        ),
        call("other", "Skill", json!({"skill":"plugin:HIDDEN"})),
        call(
            "Task",
            "Task",
            json!({"subagent_type":"reviewer","prompt":"HIDDEN"})
        )
    ]);
    let events = receive(&mut adapter, assistant("e", "claude-opus-6", calls));
    assert_eq!(events.len(), 5);
    assert_eq!(events[0]["outside_actions"], json!(["merge pull request"]));
    assert_eq!(events[1]["background"], true);
    assert_eq!(events[2]["skill"], "brief.v2");
    assert!(events[3].get("skill").is_none());
    assert_eq!(events[4]["subagent"]["type"], "reviewer");
}

#[tokio::test(start_paused = true)]
async fn thinking_signals_are_empty_and_new_blocks_restart_the_interval() {
    let mut adapter = turn();
    let begin = stream(json!({"type":"content_block_start",
        "content_block":{"type":"thinking","thinking":"HIDDEN"}}));
    let tick = stream(json!({"type":"content_block_delta",
        "delta":{"type":"thinking_delta","thinking":"HIDDEN"}}));
    let expected = [json!({"kind":"delta","delta_kind":"thought","text":"",
        "thread_id":adapter.thread_id(),"turn_id":adapter.turn_id()})];
    assert_eq!(receive(&mut adapter, begin.clone()), expected);
    for _ in 0..1000 {
        assert!(receive(&mut adapter, tick.clone()).is_empty());
    }
    tokio::time::advance(Duration::from_secs(6)).await;
    assert_eq!(receive(&mut adapter, begin.clone()), expected);
    tokio::time::advance(Duration::from_millis(9999)).await;
    let mut child = begin;
    child["parent_tool_use_id"] = json!("worker");
    assert!(receive(&mut adapter, child).is_empty());
    assert!(receive(&mut adapter, tick.clone()).is_empty());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(receive(&mut adapter, tick.clone()), expected);
    assert!(receive(&mut adapter, tick).is_empty());
}

fn thought(text: &str) -> Value {
    json!({"type":"thinking","thinking":text})
}

#[test]
fn progress_precedes_the_early_call_and_never_becomes_the_answer() {
    let mut adapter = turn();
    let model = "claude-fable-5-1";
    let intro = "Preparing the report.";
    for text in ["HIDDEN", intro] {
        let frame = assistant("m", model, json!([thought(text)]));
        assert!(receive(&mut adapter, frame).is_empty());
    }
    let mut child = start("nested", "Write");
    child["parent_tool_use_id"] = json!("worker");
    let nested = receive(&mut adapter, child);
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0]["kind"], "tool");
    let events = receive(&mut adapter, start("report", "Write"));
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], "message");
    assert_eq!(events[0]["item_id"], "m:thinking");
    assert_eq!(events[0]["progress"], true);
    assert_eq!(events[0]["final"], false);
    assert_eq!(events[0]["text"], intro);
    assert_eq!(events[1]["kind"], "tool");
    let report = call("report", "Write", json!({"content":"HIDDEN"}));
    let blocks = json!([thought("HIDDEN"), thought(intro), report]);
    let full = assistant("m", model, blocks);
    assert!(receive(&mut adapter, full).is_empty());
    let end = receive(&mut adapter, json!({"type":"result","is_error":false}));
    assert!(end.iter().all(|e| e["kind"] != "message"));
}

#[test]
fn progress_is_scoped_to_adjacent_blocks_on_supported_models() {
    let shell = call("shell", "Bash", json!({"command":"ls"}));
    let pair = json!([thought("HIDDEN"), thought("Listing files.")]);
    for model in ["claude-sonnet-5-2", "claude-haiku-6"] {
        let mut adapter = turn();
        assert!(receive(&mut adapter, assistant("m", model, pair.clone())).is_empty());
        assert!(receive(&mut adapter, start("shell", "Bash")).is_empty());
        let events = receive(&mut adapter, assistant("m", model, json!([shell])));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["text"], "Listing files.");
        assert_eq!(events[1]["tool"], "Bash");
    }
    for model in [
        "claude-opus-5-20251101",
        "claude-sonnet-4-5",
        "claude-opus-5",
    ] {
        let mut adapter = turn();
        let blocks = json!([thought("HIDDEN"), thought("HIDDEN"), shell]);
        let events = receive(&mut adapter, assistant("m", model, blocks));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["kind"], "tool");
    }
    let model = "claude-opus-5-3";
    for blocks in [
        json!([thought("HIDDEN"), shell]),
        json!([thought("HIDDEN"), thought("  "), shell]),
        json!([thought("HIDDEN"), thought("HIDDEN"), {"type":"redacted_thinking"}, shell]),
    ] {
        let events = receive(&mut turn(), assistant("m", model, blocks));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["kind"], "tool");
    }
    let mut adapter = turn();
    receive(&mut adapter, assistant("m", model, pair.clone()));
    let boundary = stream(json!({"type":"message_start","message":{"id":"next"}}));
    receive(&mut adapter, boundary);
    assert_eq!(receive(&mut adapter, start("second", "Read")).len(), 1);
    receive(&mut adapter, assistant("next", model, pair));
    let events = receive(&mut adapter, assistant("last", model, json!([shell])));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "tool");
}
