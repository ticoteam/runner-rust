//! In-memory JSON-RPC exchanges. The server can ask a question on the same
//! numeric ID as an outstanding client request, or reply out of order.
use super::*;

fn write(batch: Vec<Effect>) -> Value {
    let [Effect::Write(frame)] = batch.as_slice() else {
        panic!("expected one outgoing frame, got {batch:?}")
    };
    frame.clone()
}

fn answer(host: &mut Adapter, id: u64, result: Value) -> Vec<Effect> {
    host.receive(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn open(settings: Value) -> (Adapter, Value) {
    let mut host = Adapter::new("codex", settings).unwrap();
    let init = write(host.begin("hello"));
    assert_eq!(init["id"], 1);
    let batch = answer(&mut host, 1, json!({}));
    let [Effect::Write(ready), Effect::Write(next)] = batch.as_slice() else {
        panic!("missing initialization exchange")
    };
    assert_eq!(
        ready,
        &json!({"jsonrpc":"2.0","method":"initialized","params":{}})
    );
    (host, next.clone())
}

fn started(thread: &str, turn: &str) -> Value {
    json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}})
}

fn finish(host: &mut Adapter, turn: &str) {
    host.receive(
        json!({"method":"turn/completed","params":{"threadId":"main",
        "turn":{"id":turn,"status":"completed"}}}),
    );
    assert!(!host.active());
}

#[test]
fn server_request_ids_never_consume_the_clients_pending_response() {
    let mut host = Adapter::new("codex", json!({})).unwrap();
    let init = write(host.begin("hello"));
    assert_eq!(init["method"], "initialize");
    for (method, id, result) in [
        (
            "item/commandExecution/requestApproval",
            json!(1),
            json!({"decision":"decline"}),
        ),
        (
            "item/fileChange/requestApproval",
            json!("one"),
            json!({"decision":"decline"}),
        ),
        (
            "item/tool/requestUserInput",
            json!(0),
            json!({"answers":{}}),
        ),
        (
            "item/permissions/requestApproval",
            json!(2),
            json!({"permissions":{},"scope":"turn"}),
        ),
        (
            "mcpServer/elicitation/request",
            json!("two"),
            json!({"action":"cancel","content":null}),
        ),
    ] {
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{}});
        assert_eq!(
            write(host.receive(request)),
            json!({"jsonrpc":"2.0","id":id,"result":result})
        );
    }
    let unknown = json!({"id":"ask","method":"synthetic/unhandled"});
    assert_eq!(
        write(host.receive(unknown)),
        json!({"jsonrpc":"2.0","id":"ask","error":{"code":-32601,"message":"Unsupported request"}})
    );
    for id in [json!("1"), json!(-1), json!(7), Value::Null] {
        assert!(host.receive(json!({"id":id,"result":{}})).is_empty());
    }
    let batch = answer(&mut host, 1, json!({}));
    assert!(
        matches!(&batch[..], [Effect::Write(_), Effect::Write(v)] if v["method"] == "thread/start")
    );
    assert!(answer(&mut host, 1, json!({})).is_empty());
}

#[test]
fn only_an_unwritable_turn_returns_a_refused_steer_to_the_queue() {
    for (reason, kind) in [
        ("no active turn to steer", "steer_refused"),
        ("expected active turn id a but found b", "steer_refused"),
        ("cannot steer a compact turn", "steer_refused"),
        ("turn already ended", "steer_refused"),
        ("input must not be empty", "turn_failed"),
    ] {
        let (mut host, _) = open(json!({}));
        write(answer(&mut host, 2, json!({"thread":{"id":"main"}})));
        host.receive(started("main", "a"));
        let steer = write(host.steer_message("m", "follow up"));
        assert_eq!(
            steer["params"],
            json!({"threadId":"main","expectedTurnId":"a","clientUserMessageId":"m",
                "input":[{"type":"text","text":"follow up"}]})
        );
        let result = host.receive(json!({"id":steer["id"],"error":{"message":reason}}));
        assert!(matches!(&result[..], [Effect::Event(row)] if row["kind"] == kind));
        assert_eq!(host.active(), kind == "steer_refused");
        assert!(!host.steer_pending());
        assert!(host.accepted_steers().is_empty());
    }
}

#[test]
fn thread_options_and_turn_mode_are_consistent_on_start_resume_and_fork() {
    for (mut settings, method) in [
        (json!({}), "thread/start"),
        (json!({"thread_id":"main"}), "thread/resume"),
        (json!({"fork_from":"base"}), "thread/fork"),
    ] {
        settings["model"] = json!("synthetic");
        settings["cwd"] = json!("work");
        settings["verbosity"] = json!("low");
        settings["reasoning_effort"] = json!("high");
        let (mut host, request) = open(settings);
        let args = &request["params"];
        assert_eq!(request["method"], method);
        assert_eq!(args["config"]["features.memories"], false);
        assert_eq!(args["config"]["model_verbosity"], "low");
        assert_eq!(args["config"]["model_reasoning_effort"], "high");
        assert_eq!(args["model"], "synthetic");
        assert_eq!(args["cwd"], "work");
        assert_eq!(
            args.get("excludeTurns").is_some(),
            method == "thread/resume"
        );
        let start = write(answer(&mut host, 2, json!({"thread":{"id":"main"}})));
        assert_eq!(start["method"], "turn/start");
        let turn = &start["params"];
        assert_eq!(turn["threadId"], "main");
        assert_eq!(turn["input"], json!([{"type":"text","text":"hello"}]));
        assert_eq!(turn["cwd"], args["cwd"]);
        assert_eq!(turn["model"], args["model"]);
        assert_eq!(turn["effort"], "high");
        assert_eq!(turn["summary"], "auto");
        assert_eq!(turn["approvalPolicy"], args["approvalPolicy"]);
        assert_eq!(turn["approvalsReviewer"], "user");
        assert_eq!(
            turn["collaborationMode"],
            json!({"mode":"default","settings":{"model":"synthetic","reasoning_effort":"high"}})
        );
    }
    let (mut host, request) = open(json!({"effort":""}));
    let config = &request["params"]["config"];
    assert!(config.get("model_verbosity").is_none());
    assert!(config.get("model_reasoning_effort").is_none());
    let start = write(answer(&mut host, 2, json!({"thread":{"id":"main"}})));
    for key in ["model", "effort", "collaborationMode", "cwd"] {
        assert!(start["params"].get(key).is_none());
    }
}

#[test]
fn only_the_first_valid_parent_turn_announces_the_thread() {
    for settings in [json!({}), json!({"thread_id":"old"})] {
        let (mut host, _) = open(settings);
        let thread = json!({"id":"main"});
        write(answer(&mut host, 2, json!({"thread":thread})));
        assert!(!host.confirmed());
        let notice = json!({"method":"thread/started","params":{"thread":thread}});
        assert!(host.receive(notice).is_empty());
        let child = json!({"id":"child","source":{"subAgent":{
            "thread_spawn":{"parent_thread_id":"main"}}}});
        host.receive(json!({"method":"thread/started","params":{"thread":child}}));
        assert!(host.receive(started("child", "other")).is_empty());
        assert!(host.receive(started("main", " ")).is_empty());
        assert!(host.receive(started("elsewhere", "first")).is_empty());
        assert!(answer(&mut host, 3, json!({"turn":{"id":"first"}})).is_empty());
        assert!(!host.confirmed());
        assert_eq!(
            host.receive(started("main", "first")),
            [
                event(
                    "status",
                    Some("main"),
                    Some("first"),
                    json!({"state":"active","tool_events":true})
                ),
                event(
                    "thread_confirmed",
                    Some("main"),
                    Some("first"),
                    json!({"session_id":"main"})
                )
            ]
        );
        assert!(host.confirmed());
        finish(&mut host, "first");
        write(host.begin("again"));
        let next = host.receive(started("main", "second"));
        assert!(matches!(&next[..], [Effect::Event(v)] if v["kind"] == "status"));
        assert!(answer(&mut host, 4, json!({"turn":{"id":"second"}})).is_empty());
    }
}

#[test]
fn explicit_skill_inputs_are_counted_once_per_item_and_only_by_name() {
    let (mut host, _) = open(json!({}));
    write(answer(&mut host, 2, json!({"thread":{"id":"main"}})));
    host.receive(started("main", "first"));
    let selected = json!({"type":"userMessage","id":"u1","clientId":"input-1","content":[
        {"type":"text","text":"$other"},
        {"type":"mention","name":"mention"},
        {"type":"skill","name":"../oops"},
        {"type":"skill","name":"Upper"},
        {"type":"skill","name":"a".repeat(81)},
        {"type":"skill","name":"brief","path":"synthetic/secret-folder/SKILL.md"},
        {"type":"skill","name":"brief"}
    ]});
    let item = |method: &str, thread: &str, input: &Value| json!({"method":method,"params":{"threadId":thread,"turnId":"first","item":input}});
    let child = json!({"id":"child","parentThreadId":"main"});
    host.receive(json!({"method":"thread/started","params":{"thread":child}}));
    assert!(
        host.receive(item("item/started", "child", &selected))
            .is_empty()
    );
    assert!(!host.input_recorded("input-1"));
    let read = json!({"type":"commandExecution","id":"read","command":"cat docs/SKILL.md"});
    let events = host.receive(item("item/started", "main", &read));
    assert!(matches!(&events[..], [Effect::Event(v)] if v["tool"] == "shell"));
    assert_eq!(
        host.receive(item("item/started", "main", &selected)),
        [
            Effect::Event(json!({"kind":"tool","thread_id":"main","turn_id":"first",
                "tool":"Skill","item_id":"skill:u1:brief","parent_id":null,
                "status":"started","summary":"","skill":"brief"})),
            Effect::Event(json!({"kind":"tool","thread_id":"main","turn_id":"first",
                "tool":"Skill","item_id":"skill:u1:brief","parent_id":null,"status":"completed"}))
        ]
    );
    assert!(host.input_recorded("input-1"));
    assert!(
        host.receive(item("item/completed", "main", &selected))
            .is_empty()
    );
    let mut another = selected;
    another["id"] = json!("");
    assert!(
        host.receive(item("item/completed", "main", &another))
            .is_empty()
    );
    another["id"] = json!("u2");
    assert_eq!(
        host.receive(item("item/completed", "main", &another)).len(),
        2
    );
}

fn roots(id: u64, paths: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"skills/extraRoots/set","id":id,"params":{"extraRoots":paths}})
}

#[test]
fn staged_company_directory_goes_only_to_the_root_request() {
    let stage = std::path::Path::new("fixture-state/skill-sessions/staged");
    let mut settings = json!({});
    crate::services::configure_skills(&mut settings, stage);
    crate::services::configure_skills(&mut settings, stage);
    let (mut host, root) = open(settings);
    assert_eq!(root, roots(2, json!([stage.join(".claude/skills")])));
    let params = write(answer(&mut host, 2, json!({})));
    assert!(!params.to_string().contains("skill-sessions"));
    assert!(!host.args().join(" ").contains("skill-sessions"));
}

fn with_skills() -> Adapter {
    let (mut host, request) = open(json!({"skill_roots":["first-folder"]}));
    assert_eq!(request, roots(2, json!(["first-folder"])));
    let thread = write(answer(&mut host, 2, json!({})));
    assert_eq!(thread["method"], "thread/start");
    assert!(!thread.to_string().contains("first-folder"));
    let start = write(answer(&mut host, 3, json!({"thread":{"id":"main"}})));
    assert_eq!(start["method"], "turn/start");
    assert!(!start.to_string().contains("first-folder"));
    host.receive(started("main", "one"));
    finish(&mut host, "one");
    host
}

#[test]
fn warm_root_changes_and_removal_precede_the_next_input() {
    let mut host = with_skills();
    host.refresh_codex_skills(&json!({"skill_roots":["first-folder"]}));
    assert_eq!(write(host.begin("same"))["method"], "turn/start");
    host.receive(started("main", "two"));
    finish(&mut host, "two");

    for (request, turn, paths) in [
        (6, "three", json!(["second-folder"])),
        (8, "four", json!([])),
    ] {
        host.refresh_codex_skills(&json!({"skill_roots":paths}));
        assert_eq!(write(host.begin(turn)), roots(request, paths));
        assert!(host.opening());
        assert!(answer(&mut host, request - 1, json!({})).is_empty());
        assert!(host.receive(started("main", "premature")).is_empty());
        assert!(host.turn_id().is_none());
        let next = write(answer(&mut host, request, json!({})));
        assert!(!host.opening());
        assert_eq!(next["method"], "turn/start");
        assert_eq!(next["params"]["input"][0]["text"], turn);
        host.receive(started("main", turn));
        finish(&mut host, turn);
    }
    host.refresh_codex_skills(&json!({}));
    assert_eq!(write(host.begin("still empty"))["method"], "turn/start");
}

#[test]
fn refused_initial_roots_are_optional_but_stale_roots_block_the_prompt() {
    let (mut cold, _) = open(json!({"skill_roots":["optional"]}));
    let declined = json!({"id":2,"error":{"message":"method unavailable"}});
    assert_eq!(write(cold.receive(declined))["method"], "thread/start");
    write(answer(&mut cold, 3, json!({"thread":{"id":"main"}})));
    cold.receive(started("main", "one"));
    finish(&mut cold, "one");
    assert_eq!(write(cold.begin("retry")), roots(5, json!(["optional"])));

    for (settings, reply) in [
        (json!({}), json!({"id":5,"error":{"message":"refused"}})),
        (json!({"skill_roots":["other"]}), json!({"id":5})),
    ] {
        let mut warm = with_skills();
        warm.refresh_codex_skills(&settings);
        assert_eq!(
            write(warm.begin("withheld"))["method"],
            "skills/extraRoots/set"
        );
        let batch = warm.receive(reply);
        assert!(matches!(&batch[..], [Effect::Event(v)] if v["kind"] == "turn_failed"));
        assert!(!warm.active());
        assert!(warm.opening());
        assert!(answer(&mut warm, 5, json!({})).is_empty());
    }
}

fn instructed(settings: Value) -> (Adapter, Value) {
    let mut host = Adapter::new("codex", settings).unwrap();
    write(host.begin_codex("Rules\n\nFirst", &["Rules".to_owned()]));
    let batch = answer(&mut host, 1, json!({"userAgent":"tico-keeper/0.172.0"}));
    let Some(Effect::Write(next)) = batch.last() else {
        panic!("missing request after initialization")
    };
    let next = next.clone();
    (host, next)
}

#[test]
fn a_replacement_session_divides_the_prompt_rendered_for_it() {
    for (rendered, text, retained) in [
        ("Rules\n\nReplayed", "Replayed", true),
        ("Other rules\n\nReplayed", "Other rules\n\nReplayed", false),
    ] {
        let (mut host, resume) = instructed(json!({"thread_id":"gone"}));
        assert_eq!(resume["method"], "thread/resume");
        let missing = json!({"id":2,"error":{"message":"no rollout found for thread id"}});
        let batch = host.receive(missing);
        assert!(matches!(batch.last(), Some(Effect::Write(v)) if v["method"] == "thread/start"));
        let mut batch = answer(&mut host, 3, json!({"thread":{"id":"main"}}));
        host.codex_replacement_prompt(&mut batch, |_| rendered.to_owned());
        let start = write(batch);
        assert_eq!(start["params"]["input"][0]["text"], text);
        assert_eq!(start["params"].get("additionalContext").is_some(), retained);
        assert_eq!(host.turn.prompt, text);
    }
}

#[test]
fn a_new_skill_folder_and_new_instructions_reach_a_warm_process() {
    let (mut host, root) = instructed(json!({"skill_roots":["first-folder"]}));
    assert_eq!(root, roots(2, json!(["first-folder"])));
    write(answer(&mut host, 2, json!({})));
    write(answer(&mut host, 3, json!({"thread":{"id":"main"}})));
    host.receive(started("main", "one"));
    finish(&mut host, "one");

    host.refresh_codex_skills(&json!({"skill_roots":["second-folder"]}));
    let request = write(host.begin_codex("New rules\n\nSecond", &["New rules".to_owned()]));
    assert_eq!(request, roots(5, json!(["second-folder"])));
    let start = write(answer(&mut host, 5, json!({})));
    assert_eq!(start["params"]["input"][0]["text"], "Second");
    assert_eq!(
        start["params"]["additionalContext"],
        json!({"tico_instructions_01":{"kind":"application","value":"New rules"}})
    );
    host.receive(started("main", "two"));
    finish(&mut host, "two");

    // A resident call has its own primer and no attempt's instructions.
    host.open_voice();
    assert!(host.codex.standing.value().is_none());
}

fn maintenance() -> (Adapter, u64) {
    let (mut host, start) = open(json!({}));
    let run = write(answer(
        &mut host,
        start["id"].as_u64().unwrap(),
        json!({"thread":{"id":"main"}}),
    ));
    answer(
        &mut host,
        run["id"].as_u64().unwrap(),
        json!({"turn":{"id":"previous"}}),
    );
    finish(&mut host, "previous");
    let compact = write(host.begin_compaction());
    assert_eq!(compact["method"], "thread/compact/start");
    assert_eq!(compact["params"]["threadId"], "main");
    assert!(!host.codex_parkable());
    (host, compact["id"].as_u64().unwrap())
}

#[tokio::test(start_paused = true)]
async fn maintenance_needs_acceptance_and_the_first_matching_end_in_either_order() {
    use tokio::time::{Duration, Instant, advance};
    for notice in [
        json!({"method":"thread/compacted","params":{"threadId":"main"}}),
        json!({"method":"item/completed","params":{"threadId":"main","turnId":"m",
            "item":{"type":"contextCompaction"}}}),
        json!({"method":"turn/completed","params":{"threadId":"main",
            "turn":{"id":"m","status":"completed"}}}),
    ] {
        for early in [true, false] {
            let (mut host, key) = maintenance();
            let request_deadline = Instant::now() + Duration::from_secs(120);
            assert_eq!(host.compaction_deadline(), Some(request_deadline));
            assert!(host.receive(started("main", "m")).is_empty());
            for (thread, turn) in [("other", "m"), ("main", "previous"), ("main", "other")] {
                host.receive(json!({"method":"turn/completed","params":{
                    "threadId":thread,"turn":{"id":turn,"status":"failed"}}}));
                assert!(host.active());
            }
            advance(Duration::from_secs(10)).await;
            let done = if early {
                assert!(host.receive(notice.clone()).is_empty());
                host.receive(json!({"method":"turn/completed","params":{
                    "threadId":"main","turn":{"id":"m","status":"failed"}}}));
                assert!(host.active());
                assert_eq!(host.compaction_deadline(), Some(request_deadline));
                answer(&mut host, key, json!({}))
            } else {
                assert!(answer(&mut host, key, json!({})).is_empty());
                assert!(host.active());
                assert_eq!(
                    host.compaction_deadline(),
                    Some(Instant::now() + Duration::from_secs(540))
                );
                host.receive(notice.clone())
            };
            assert!(matches!(&done[..], [Effect::Event(e)] if e["kind"] == "turn_completed"));
            assert!(!host.active());
            assert!(host.codex_parkable());
            let next = write(host.begin("Continue"));
            assert_eq!(next["method"], "turn/start");
            assert!(
                host.receive(json!({"method":"turn/completed","params":{
                "threadId":"main","turn":{"id":"m","status":"completed"}}}))
                    .is_empty()
            );
            assert!(host.active());
        }
    }
}

#[test]
fn early_completion_cannot_override_a_refused_request_or_a_lost_process() {
    for exit in [true, false] {
        let (mut host, key) = maintenance();
        host.receive(json!({"method":"thread/compacted","params":{"threadId":"main"}}));
        assert!(host.active());
        let done = if exit {
            host.exit(1, "")
        } else {
            host.receive(json!({"id":key,"error":{"message":"not accepted"}}))
        };
        assert!(!host.active());
        assert!(done.iter().any(|effect| matches!(effect, Effect::Event(e)
            if e["kind"] == "turn_failed")));
        assert!(!host.codex_parkable());
    }
}

#[test]
fn an_interrupted_maintenance_turn_cannot_start_the_next_prompt() {
    let (mut host, key) = maintenance();
    answer(&mut host, key, json!({}));
    let done = host.receive(json!({"method":"turn/completed","params":{
        "threadId":"main","turn":{"id":"m","status":"interrupted"}}}));
    assert!(matches!(&done[..], [Effect::Event(e)] if e["kind"] == "turn_failed"));
    assert!(!host.active());
}

#[tokio::test(start_paused = true)]
async fn only_a_matching_interrupt_receipt_allows_one_late_end_window() {
    use tokio::time::{Duration, Instant, advance};
    for (reply, accepted) in [
        (json!({"result":{}}), true),
        (json!({"result":{"turnId":"a"}}), true),
        (json!({"result":{"turnId":"another"}}), false),
        (json!({"error":{"message":"not accepted"}}), false),
        (json!({}), false),
    ] {
        let (mut host, _) = open(json!({}));
        write(answer(&mut host, 2, json!({"thread":{"id":"main"}})));
        host.receive(started("main", "a"));
        let stop = write(host.interrupt());
        assert_eq!(stop["method"], "turn/interrupt");
        assert_eq!(host.codex_stop_deadline(), None);

        // A server request on the same id and a different numeric response
        // cannot grant the wait or consume our response.
        let key = stop["id"].as_u64().unwrap();
        host.receive(json!({"method":"item/commandExecution/requestApproval","id":key}));
        answer(&mut host, key + 1, json!({}));
        assert_eq!(host.codex_stop_deadline(), None);

        let mut reply = reply;
        reply["id"] = json!(key);
        host.receive(reply);
        let until = accepted.then(|| Instant::now() + Duration::from_secs(15));
        assert_eq!(host.codex_stop_deadline(), until);
        advance(Duration::from_secs(3)).await;
        answer(&mut host, key, json!({}));
        assert_eq!(host.codex_stop_deadline(), until);
        assert!(host.active());
        host.receive(json!({"method":"turn/completed","params":{
            "threadId":"main","turn":{"id":"a","status":"interrupted"}}}));
        assert_eq!(host.codex_stop_deadline(), None);
        assert!(!host.active());
    }
}
