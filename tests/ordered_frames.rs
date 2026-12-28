//! Synthetic exchanges missing from the recorded corpus. Compare the full
//! sequence returned by each call, including events and unexpected writes.
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use uuid::Uuid;

fn rpc(id: u64, method: &str, params: Value) -> Effect {
    Effect::Write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
}

fn reply(adapter: &mut Adapter, id: u64, result: Value) -> Vec<Effect> {
    adapter.receive(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

#[test]
fn codex_refused_skill_roots_then_archived_resume_review_stop_and_compact() {
    let mut a = Adapter::new(
        "codex",
        json!({"thread_id":"saved","cwd":"work","skill_roots":["one","two"],"effort":"high"}),
    )
    .unwrap();
    assert_eq!(
        a.begin("/review this change"),
        [rpc(
            1,
            "initialize",
            json!({
                "clientInfo":{"name":"tico-keeper","title":"Tico keeper","version":"0.1"},
                "capabilities":{"experimentalApi":true,"optOutNotificationMethods":["turn/diff/updated"]}
            })
        )]
    );
    assert_eq!(
        reply(&mut a, 1, json!({})),
        [
            Effect::Write(json!({"jsonrpc":"2.0","method":"initialized","params":{}})),
            rpc(
                2,
                "skills/extraRoots/set",
                json!({"extraRoots":["one","two"]})
            )
        ]
    );
    let resume = |id| {
        rpc(
            id,
            "thread/resume",
            json!({
                "threadId":"saved","excludeTurns":true,"cwd":"work","approvalsReviewer":"user",
                "sandbox":"danger-full-access","approvalPolicy":{"granular":{
                    "mcp_elicitations":true,"request_permissions":false,"rules":false,
                    "sandbox_approval":false,"skill_approval":false
                }},
                "config":{"model_reasoning_effort":"high","features.memories":false,
                    "model_auto_compact_token_limit":250000,
                    "shell_environment_policy":{"inherit":"core","set":{}}}
            }),
        )
    };
    assert_eq!(
        a.receive(json!({"id":2,"error":{"message":"unsupported"}})),
        [resume(3)]
    );
    let thread = json!({"threadId":"saved"});
    assert_eq!(
        a.receive(json!({"id":3,"error":{"message":"archived"}})),
        [rpc(4, "thread/unarchive", thread.clone())]
    );
    assert_eq!(reply(&mut a, 4, json!({})), [resume(5)]);
    assert_eq!(
        reply(&mut a, 5, json!({"thread":{"id":"saved"}})),
        [rpc(
            6,
            "review/start",
            json!({"threadId":"saved","target":{"type":"custom","instructions":"this change"}})
        )]
    );
    assert!(reply(&mut a, 6, json!({"turn":{"id":"live"}})).is_empty());
    assert_eq!(
        a.interrupt(),
        [rpc(
            7,
            "turn/interrupt",
            json!({"threadId":"saved","turnId":"live"})
        )]
    );
    assert!(a.interrupt().is_empty());
    assert!(reply(&mut a, 7, json!({})).is_empty());
    let done = json!({"method":"turn/completed","params":{
        "threadId":"saved","turn":{"id":"live","status":"interrupted"}
    }});
    assert_eq!(
        a.receive(done.clone()),
        [Effect::Event(json!({
            "kind":"turn_completed","thread_id":"saved","turn_id":"live","status":"interrupted"
        }))]
    );
    assert_eq!(
        a.begin("/compact"),
        [rpc(8, "thread/compact/start", thread)]
    );
    assert!(a.receive(done).is_empty());
    let result = reply(&mut a, 8, json!({}));
    let turn = a.turn_id().unwrap();
    assert_eq!(Uuid::parse_str(turn).unwrap().get_version_num(), 4);
    assert_eq!(
        result,
        [Effect::Event(json!({
            "kind":"turn_completed","thread_id":"saved","turn_id":turn,"status":"completed"
        }))]
    );
}

#[test]
fn claude_warm_turn_accepts_only_its_echo_and_its_interrupt_response() {
    let mut a = Adapter::new("claude", json!({"thread_id":"saved"})).unwrap();
    let mut ids = std::collections::HashSet::new();
    let mut fresh = |effect: &Effect, field: &str| {
        let Effect::Write(frame) = effect else {
            panic!("missing input")
        };
        let text = frame[field].as_str().unwrap();
        let id = Uuid::parse_str(text).unwrap();
        assert!(id.get_version_num() == 4 && id.to_string() == text && ids.insert(id));
        text.to_owned()
    };
    let message = |id: &str, text: &str| {
        json!({"type":"user","uuid":id,
            "message":{"role":"user","content":[{"type":"text","text":text}]}})
    };
    let started = a.begin("first");
    let first = fresh(&started[1], "uuid");
    assert_eq!(
        started,
        [
            Effect::Event(json!({"kind":"status","state":"active","tool_events":true,
                "warm":false,"warm_miss":"not_reused","thread_id":"saved","turn_id":a.turn_id()})),
            Effect::Write(message(&first, "first"))
        ]
    );
    let result = json!({"type":"result","subtype":"success","stop_reason":"end_turn"});
    let turn = a.turn_id().unwrap().to_owned();
    assert_eq!(
        a.receive(result.clone()),
        [
            Effect::Event(json!({"kind":"turn_completed","status":"completed",
                "stop_reason":"end_turn","thread_id":"saved","turn_id":turn})),
            Effect::Event(
                json!({"kind":"status","state":"idle","thread_id":"saved","turn_id":turn})
            )
        ]
    );
    let warm = a.begin("second");
    let current = a.turn_id().unwrap().to_owned();
    assert_ne!(turn, current);
    let second = fresh(&warm[1], "uuid");
    assert_eq!(
        warm,
        [
            Effect::Event(json!({"kind":"status","state":"active","tool_events":true,
                "warm":true,"thread_id":"saved","turn_id":current})),
            Effect::Write(message(&second, "second"))
        ]
    );
    assert!(a.receive(message(&first, "first")).is_empty());
    assert!(a.receive(result).is_empty());
    assert!(a.receive(message(&second, "second")).is_empty());
    let steer = a.steer("third");
    let queued = fresh(&steer[0], "uuid");
    let mut next = message(&queued, "third");
    next["priority"] = json!("next");
    assert_eq!(steer, [Effect::Write(next)]);
    let stop = a.interrupt();
    let request = fresh(&stop[0], "request_id");
    assert_eq!(
        stop,
        [Effect::Write(
            json!({"type":"control_request","request_id":request,
            "request":{"subtype":"interrupt","cancel_queued":true}})
        )]
    );
    let response = |id: &str| json!({"type":"control_response","response":{"request_id":id}});
    assert!(a.receive(response(&queued)).is_empty());
    assert!(a.active());
    assert_eq!(
        a.receive(response(&request)),
        [
            Effect::Event(json!({"kind":"turn_completed","status":"interrupted",
                "thread_id":"saved","turn_id":current})),
            Effect::Event(
                json!({"kind":"status","state":"idle","thread_id":"saved","turn_id":current})
            )
        ]
    );
    assert!(a.exit(143, "").is_empty());
}
