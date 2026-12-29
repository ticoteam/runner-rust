//! Synthetic supplements to the pinned ACP and Pi event-only fixtures.
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use uuid::Uuid;

// Keep writes and events in wire order. Reduce only the generated envelope
// fields on events; every field of an outgoing JSON object is compared.
fn effects(batch: Vec<Effect>) -> Vec<Value> {
    batch
        .into_iter()
        .map(|effect| match effect {
            Effect::Write(frame) => json!({"write":frame}),
            Effect::Event(mut event) => {
                let fields = event.as_object_mut().unwrap();
                fields.remove("turn_id");
                fields.remove("thread_id");
                event
            }
            other => panic!("unexpected effect {other:?}"),
        })
        .collect()
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"write":{"jsonrpc":"2.0","id":id,"method":method,"params":params}})
}

fn prompt(id: u64, sid: &str, text: &str) -> Value {
    rpc(
        id,
        "session/prompt",
        json!({"sessionId":sid,"prompt":[{"type":"text","text":text}]}),
    )
}

fn response(a: &mut Adapter, id: u64, result: Value) -> Vec<Value> {
    effects(a.receive(json!({"jsonrpc":"2.0","id":id,"result":result})))
}

fn open(a: &mut Adapter, version: &str, caps: Value) -> Vec<Value> {
    assert_eq!(
        effects(a.begin("turn one")),
        [
            json!({"kind":"status","state":"active"}),
            rpc(
                1,
                "initialize",
                json!({"protocolVersion":1,
            "clientCapabilities":{"terminal":false,"fs":{"readTextFile":false,"writeTextFile":false}},
            "clientInfo":{"name":"tico","title":"Tico","version":env!("CARGO_PKG_VERSION")}})
            )
        ]
    );
    assert_eq!(
        response(
            a,
            1,
            json!({"agentInfo":{"version":version},"agentCapabilities":caps})
        ),
        [rpc(2, "authenticate", json!({"methodId":"oauth-personal"}))]
    );
    response(a, 2, json!({}))
}

fn fresh(version: &str) -> Adapter {
    let mut a = Adapter::new("antigravity", json!({})).unwrap();
    assert_eq!(
        open(&mut a, version, json!({})),
        [rpc(3, "session/new", json!({"cwd":".","mcpServers":[]}))]
    );
    assert_eq!(
        response(&mut a, 3, json!({"sessionId":"S"})),
        [prompt(4, "S", "turn one")]
    );
    a
}

fn chunk(a: &mut Adapter, text: &str) -> Vec<Value> {
    effects(a.receive(
        json!({"method":"session/update","params":{"sessionId":"S","update":{
            "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}
        }}}),
    ))
}

#[test]
fn acp_resume_recovers_model_and_effort_before_prompt() {
    let mut a = Adapter::new(
        "antigravity",
        json!({
            "thread_id":"saved","company_skills":"skills","model":"demo-low","effort":"medium"
        }),
    )
    .unwrap();
    assert_eq!(
        open(
            &mut a,
            "agy_acp_server_1.5.1",
            json!({
                "loadSession":true,"sessionCapabilities":{"resume":{},"additionalDirectories":{}}
            })
        ),
        [rpc(
            3,
            "session/resume",
            json!({
                "cwd":".","sessionId":"saved","mcpServers":[],"additionalDirectories":["skills"]
            })
        )]
    );
    assert_eq!(
        response(&mut a, 3, json!({})),
        [rpc(
            4,
            "session/set_config_option",
            json!({"sessionId":"saved","configId":"model","value":"demo"})
        )]
    );
    let config = |level: &str| {
        json!({"configOptions":[
            {"type":"select","id":"model","currentValue":"demo","options":[{"group":"G","options":[{"value":"demo"}]}]},
            {"type":"select","category":"thought_level","id":"level","currentValue":level,"options":[{"value":"medium"},{"value":"low"}]}
        ]})
    };
    assert_eq!(
        response(&mut a, 4, config("low")),
        [rpc(
            5,
            "session/set_config_option",
            json!({"sessionId":"saved","configId":"level","value":"medium"})
        )]
    );
    assert_eq!(
        response(&mut a, 5, config("medium")),
        [prompt(6, "saved", "turn one")]
    );
    assert_eq!(effects(a.steer("next")), [prompt(7, "saved", "next")]);
    assert!(response(&mut a, 7, json!({"usage":{"cachedReadTokens":3}})).is_empty());
    assert_eq!(
        response(
            &mut a,
            6,
            json!({"stopReason":"end_turn","usage":{"inputTokens":2,"outputTokens":1}})
        ),
        [
            json!({"kind":"tokens","input":5,"output":1,"total":6,"cached":3,"usage":{"input":5,"cached":3,"output":1}}),
            json!({"kind":"message","text":"","final":true}),
            json!({"kind":"turn_completed","status":"completed"}),
            json!({"kind":"status","state":"idle"})
        ]
    );
    assert_eq!(
        effects(a.begin("two")),
        [
            json!({"kind":"status","state":"active"}),
            prompt(8, "saved", "two")
        ]
    );
    assert_eq!(effects(a.steer("warm")), [prompt(9, "saved", "warm")]);
    assert_eq!(
        effects(a.interrupt()),
        [
            json!({"write":{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"saved"}}})
        ]
    );
    assert_eq!(
        response(&mut a, 8, json!({"stopReason":"cancelled"})),
        [
            json!({"kind":"turn_completed","status":"interrupted"}),
            json!({"kind":"status","state":"idle"})
        ]
    );
    assert!(response(&mut a, 9, json!({})).is_empty());
}

#[test]
fn acp_unconfirmed_resume_never_guesses_and_load_history_is_ignored() {
    let mut a = Adapter::new(
        "agy",
        json!({"thread_id":"S","require_existing_session":true}),
    )
    .unwrap();
    assert_eq!(
        open(&mut a, "1.5.0", json!({"loadSession":true})),
        [rpc(
            3,
            "session/load",
            json!({"cwd":".","sessionId":"S","mcpServers":[]})
        )]
    );
    assert!(chunk(&mut a, "history").is_empty());
    assert_eq!(
        response(&mut a, 3, json!({})),
        [rpc(
            4,
            "session/set_config_option",
            json!({"sessionId":"S","configId":"model","value":"gemini-4-neon"})
        )]
    );
    let failed = response(&mut a, 4, json!({}));
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0]["kind"], "turn_failed");
    assert_eq!(failed[1]["state"], "idle");
    assert!(!a.active());
}

#[test]
fn acp_old_agent_does_not_steer_and_questions_never_authorize_tools() {
    let mut a = fresh("v1.4.99");
    assert!(a.steer("ignored").is_empty());
    let form = effects(
        a.receive(json!({"id":"ask","method":"session/elicitation","params":{
            "sessionId":"S","requestedSchema":{"properties":{"color":{"title":"Which color?"}}}
        }})),
    );
    assert_eq!(form.len(), 2);
    assert!(form[0]["text"].as_str().unwrap().contains("Which color?"));
    assert_eq!(
        form[1],
        json!({"write":{"jsonrpc":"2.0","id":"ask","result":{"action":"cancel"}}})
    );
    let ask = |session: &str| {
        json!({"id":5,"method":"session/request_permission","params":{
            "sessionId":session,"toolCall":{"toolCallId":"tool"},
            "options":[{"kind":"allow_always","optionId":"always"},{"kind":"allow_once","optionId":"once"}]
        }})
    };
    assert_eq!(
        effects(a.receive(ask("S"))),
        [json!({"write":{"jsonrpc":"2.0","id":5,
        "result":{"outcome":{"outcome":"selected","optionId":"once"}}}})]
    );
    assert_eq!(
        effects(a.receive(ask("other"))),
        [json!({"write":{"jsonrpc":"2.0","id":5,
        "result":{"outcome":{"outcome":"cancelled"}}}})]
    );
    let update = json!({"method":"session/update","params":{"sessionId":"S","update":{
        "sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed"
    }}});
    assert_eq!(
        effects(a.receive(update.clone())),
        [json!({"kind":"tool","tool":"tool","status":"started","item_id":"t"})]
    );
    assert!(a.receive(update).is_empty());
    let settled = response(&mut a, 4, json!({}));
    assert_eq!(settled[0]["text"], form[0]["text"]);
}

#[test]
fn acp_quota_notice_preserves_reset_and_quoted_warning_is_plain_text() {
    let notice = "⚠ Weekly quota reached. Resets in 1h2m3s.";
    let mut a = fresh("1.6.1");
    assert!(chunk(&mut a, notice).is_empty());
    assert!(chunk(&mut a, "\n").is_empty());
    let before = chrono::Utc::now().timestamp();
    let failed = response(&mut a, 4, json!({"stopReason":"end_turn"}));
    assert_eq!(failed[0]["kind"], "turn_failed");
    assert_eq!(failed[0]["class"], "usage_limit");
    assert!(!failed[0]["error"].as_str().unwrap().contains("Weekly"));
    let stamp =
        chrono::DateTime::parse_from_rfc3339(failed[0]["resets_at"].as_str().unwrap()).unwrap();
    assert!((before + 3723..=chrono::Utc::now().timestamp() + 3724).contains(&stamp.timestamp()));
    let mut a = fresh("1.6.1");
    let prefix = "⚠ This project's quota is low. ";
    assert_eq!(chunk(&mut a, prefix)[0]["text"], prefix);
    assert!(chunk(&mut a, notice).is_empty());
    assert_eq!(
        chunk(&mut a, " Wait."),
        [
            json!({"kind":"delta","delta_kind":"text","text":notice}),
            json!({"kind":"delta","delta_kind":"text","text":" Wait."})
        ]
    );
    assert_eq!(
        response(&mut a, 4, json!({}))[0]["text"],
        format!("{prefix}{notice} Wait.")
    );
}

// No Pi outbound recordings are present in the pinned fixtures. Bind each
// fresh request id once, check its shape, then compare the entire write.
fn pi_request(batch: Vec<Effect>, mut frame: Value, starts: bool) -> String {
    let got = effects(batch);
    let id = got.last().unwrap()["write"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let uuid = Uuid::parse_str(&id).unwrap();
    assert_eq!(uuid.get_version_num(), 4);
    assert_eq!(uuid.to_string(), id);
    frame["id"] = json!(id);
    let mut wanted = Vec::new();
    if starts {
        wanted.push(json!({"kind":"status","state":"active"}));
    }
    wanted.push(json!({"write":frame}));
    assert_eq!(got, wanted);
    id
}

fn ack(a: &mut Adapter, id: &str) -> Vec<Value> {
    effects(a.receive(json!({"type":"response","id":id,"success":true})))
}

#[test]
fn pi_queued_work_runs_once_and_old_interrupt_cannot_abort_a_warm_turn() {
    let mut a = Adapter::new(
        "pi",
        json!({"thread_id":"saved","session_dir":"sessions",
        "model":"kimi-k3","effort":"xhigh"}),
    )
    .unwrap();
    assert_eq!(
        a.args(),
        [
            "--mode",
            "rpc",
            "--provider",
            "openrouter",
            "--model",
            "moonshotai/kimi-k3",
            "--thinking",
            "max",
            "--tools",
            "read,bash,edit,write,grep,find,ls,tool_search",
            "--session-id",
            "saved",
            "--session-dir",
            "sessions",
            "--approve"
        ]
    );
    let first = pi_request(
        a.begin("one"),
        json!({"type":"prompt","message":"one"}),
        true,
    );
    assert!(a.receive(json!({"type":"session","id":"stale"})).is_empty());
    assert_eq!(ack(&mut a, &first), [json!({"kind":"thread_confirmed"})]);
    let steer = pi_request(
        a.steer("two"),
        json!({"type":"steer","message":"two"}),
        false,
    );
    assert_ne!(steer, first);
    assert!(ack(&mut a, &steer).is_empty());
    assert!(
        a.receive(json!({"type":"queue_update","steering":["two"],"followUp":["three"]}))
            .is_empty()
    );
    let mut repeat = a.receive(json!({"type":"agent_settled"}));
    assert_eq!(
        repeat.remove(0),
        Effect::Write(json!({"type":"clear_queue"}))
    );
    let retry = pi_request(
        repeat,
        json!({"type":"prompt","message":"two\n\nthree"}),
        false,
    );
    assert_ne!(retry, first);
    assert!(ack(&mut a, &retry).is_empty());
    let clearing = pi_request(a.interrupt(), json!({"type":"clear_queue"}), false);
    assert!(a.steer("too late").is_empty());
    assert_eq!(
        effects(a.receive(json!({"type":"agent_settled"}))),
        [
            json!({"kind":"turn_completed","status":"interrupted"}),
            json!({"kind":"status","state":"idle"})
        ]
    );
    let next = pi_request(
        a.begin("four"),
        json!({"type":"prompt","message":"four"}),
        true,
    );
    assert!(ack(&mut a, &clearing).is_empty());
    assert_eq!(ack(&mut a, &next), [json!({"kind":"thread_confirmed"})]);
    let current = pi_request(a.interrupt(), json!({"type":"clear_queue"}), false);
    assert_ne!(current, clearing);
    assert_eq!(ack(&mut a, &current), [json!({"write":{"type":"abort"}})]);
    assert!(ack(&mut a, &current).is_empty());
    assert_eq!(
        effects(a.receive(json!({"type":"agent_settled","aborted":true})))[0]["status"],
        "interrupted"
    );
}

#[test]
fn pi_manual_compaction_ignores_automatic_completion_and_prices_one_request() {
    let mut a = Adapter::new("pi", json!({})).unwrap();
    let compact = pi_request(a.begin("/compact"), json!({"type":"compact"}), true);
    assert!(ack(&mut a, &compact).is_empty());
    assert!(a.steer("queued").is_empty());
    assert!(a.receive(json!({"type":"agent_settled"})).is_empty());
    assert!(
        a.receive(json!({"type":"compaction_end","reason":"threshold","result":{}}))
            .is_empty()
    );
    assert!(!a.confirmed());
    assert_eq!(
        effects(a.receive(json!({"type":"compaction_end","reason":"manual",
        "result":{"usage":{"input":5,"cacheRead":4,"cacheWrite":1,"output":2}}}))),
        [
            json!({"kind":"thread_confirmed"}),
            json!({"kind":"tokens","input":5,"output":2,"total":7,
            "usage":{"input":10,"output":2,"cached":4,"cache_write":1,"requests":[[6,4,2]]}}),
            json!({"kind":"turn_completed","status":"completed"}),
            json!({"kind":"status","state":"idle"})
        ]
    );
    assert!(a.confirmed());
    pi_request(a.begin("/compact"), json!({"type":"compact"}), true);
    let failed =
        effects(a.receive(json!({"type":"compaction_end","reason":"manual","aborted":true})));
    assert_eq!(failed[0]["kind"], "turn_failed");
}

#[test]
fn pi_final_text_stops_at_tool_boundary_and_extension_dialogs_are_cancelled() {
    let mut a = Adapter::new("pi", json!({})).unwrap();
    let start = pi_request(
        a.begin("one"),
        json!({"type":"prompt","message":"one"}),
        true,
    );
    assert_eq!(ack(&mut a, &start), [json!({"kind":"thread_confirmed"})]);
    for method in ["confirm", "select", "input", "editor"] {
        assert_eq!(
            effects(a.receive(json!({"type":"extension_ui_request","method":method,"id":3}))),
            [json!({"write":{"type":"extension_ui_response","id":3,"cancelled":true}})]
        );
    }
    assert!(
        a.receive(json!({"type":"extension_ui_request","method":"notify","id":4}))
            .is_empty()
    );
    let body = |content: Value| json!({"type":"message_end","message":{"role":"assistant","content":content}});
    assert!(
        a.receive(body(
            json!([{"type":"text","text":"discard"},{"type":"toolCall"}])
        ))
        .is_empty()
    );
    assert_eq!(effects(a.receive(body(json!([
        {"type":"text","text":"before"},{"type":"toolCall"},"after",{"type":"text","text":"answer"}
    ])))),[json!({"kind":"message","final":false,"text":"answer"})]);
    assert!(
        a.receive(json!({"type":"turn_end","message":{"role":"user","content":"no"}}))
            .is_empty()
    );
    assert_eq!(
        effects(a.receive(json!({"type":"agent_settled"}))),
        [
            json!({"kind":"message","final":true,"text":"answer"}),
            json!({"kind":"turn_completed","status":"completed"}),
            json!({"kind":"status","state":"idle"})
        ]
    );
}

#[test]
fn pi_gateway_classification_needs_a_matching_http_status_and_error_code() {
    for (status, code, limit, class) in [
        (429, "cap_reached", true, "usage_limit"),
        (429, "out_of_credit", true, "usage_limit"),
        (401, "unknown_key", false, "permission_error"),
        (429, "unknown_key", false, ""),
        (401, "bad_request", false, ""),
    ] {
        let mut a = Adapter::new("pi", json!({"model":"tico-low-1.0"})).unwrap();
        let id = pi_request(
            a.begin("one"),
            json!({"type":"prompt","message":"one"}),
            true,
        );
        ack(&mut a, &id);
        let message = format!(
            "{status}: {}",
            json!({"error":{"code":code,"message":"failure"}})
        );
        assert!(
            a.receive(json!({"type":"message_end","message":{"role":"assistant",
            "provider":"tico","stopReason":"error","errorMessage":message,"usage":{"total":0}}}))
                .is_empty()
        );
        let settled = effects(a.receive(json!({"type":"agent_settled"})));
        let failure = &settled[0];
        assert_eq!(failure["kind"], "turn_failed");
        assert_eq!(failure["limit"], limit);
        if class.is_empty() {
            assert!(failure.get("class").is_none() && failure.get("code").is_none());
        } else {
            assert_eq!(failure["class"], class);
            assert_eq!(failure["code"], format!("api_error_{status}"));
        }
    }
}
