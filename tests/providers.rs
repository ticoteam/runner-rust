use runner_rust::providers::{
    Adapter, Cooldowns, Effect, choices, failure, history, is_limit, shell_fields,
};
use serde_json::{Value, json};

fn frames(batch: Vec<Effect>) -> Vec<Value> {
    batch
        .into_iter()
        .filter_map(|effect| {
            if let Effect::Write(v) = effect {
                Some(v)
            } else {
                None
            }
        })
        .collect()
}
fn events(batch: Vec<Effect>) -> Vec<Value> {
    batch
        .into_iter()
        .filter_map(|effect| {
            if let Effect::Event(v) = effect {
                Some(v)
            } else {
                None
            }
        })
        .collect()
}
fn reply(adapter: &mut Adapter, request: &Value, result: Value) -> Vec<Value> {
    frames(adapter.receive(json!({"jsonrpc":"2.0","id":request["id"],"result":result})))
}

#[test]
fn codex_recovers_archived_session_then_reuses_live_server() {
    let mut a = Adapter::new("codex",json!({"thread_id":"old","reasoning_effort":"high","model":"synthetic","compact_at":130000})).unwrap();
    let start = frames(a.begin("one"));
    assert_eq!(start[0]["method"], "initialize");
    let open = reply(&mut a, &start[0], json!({}));
    assert_eq!(open[1]["method"], "thread/resume");
    assert_eq!(open[1]["params"]["excludeTurns"], true);
    assert_eq!(
        open[1]["params"]["config"]["model_auto_compact_token_limit"],
        130000
    );
    let recover =
        frames(a.receive(json!({"id":open[1]["id"],"error":{"message":"archived thread"}})));
    assert_eq!(recover[0]["method"], "thread/unarchive");
    let reopen = reply(&mut a, &recover[0], json!({}));
    assert_eq!(reopen[0]["method"], "thread/resume");
    let turn = reply(&mut a, &reopen[0], json!({"thread":{"id":"old"}}));
    assert_eq!(
        turn[0]["params"]["collaborationMode"]["settings"]["reasoning_effort"],
        "high"
    );
    reply(&mut a, &turn[0], json!({"turn":{"id":"a"}}));
    let steer = frames(a.steer("two"));
    assert_eq!(steer[0]["params"]["expectedTurnId"], "a");
    let done = json!({"method":"turn/completed","params":{"threadId":"old","turn":{"id":"a","status":"completed"}}});
    assert_eq!(events(a.receive(done.clone()))[0]["kind"], "turn_completed");
    assert!(a.receive(done).is_empty());
    assert_eq!(frames(a.begin("three"))[0]["method"], "turn/start");
    assert!(a.receive(json!({"method":"item/agentMessage/delta","params":{"threadId":"old","turnId":"a","delta":"late"}})).is_empty());
}

#[test]
fn codex_incremental_meter_and_partial_window_updates() {
    let mut a = Adapter::new("codex", json!({})).unwrap();
    a.begin("hello");
    a.receive(json!({"method":"turn/started","params":{"threadId":"th","turn":{"id":"tu"}}}));
    let first = json!({"method":"thread/tokenUsage/updated","params":{"threadId":"th","turnId":"tu",
        "tokenUsage":{"last":{"inputTokens":4,"outputTokens":2},"total":{"inputTokens":104,"outputTokens":15}}}});
    assert_eq!(events(a.receive(first.clone()))[0]["usage"]["input"], 4);
    assert_eq!(events(a.receive(first))[0]["usage"]["input"], 0);
    let partial = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":35}}}});
    a.receive(json!({"method":"account/rateLimits/updated","params":{"rateLimits":{"planType":"pro","primary":{"usedPercent":10,"windowDurationMins":300}}}}));
    let updated = events(a.receive(partial.clone()));
    assert_eq!(updated[0]["window_minutes"], 300);
    assert_eq!(updated[0]["plan_type"], "pro");
    assert!(a.receive(partial).is_empty());
}

#[test]
fn claude_warm_echo_fences_prior_output_and_forks_only_once() {
    let mut a = Adapter::new(
        "claude-code",
        json!({"fork_from":"base","model":"gpt-test","effort":"xhigh"}),
    )
    .unwrap();
    assert!(a.args().contains(&"--fork-session".to_owned()));
    assert!(!a.args().contains(&"--model".to_owned()));
    a.begin("one");
    a.receive(json!({"type":"system","subtype":"init","session_id":"fork"}));
    assert_eq!(a.thread_id(), Some("fork"));
    assert!(!a.args().contains(&"--fork-session".to_owned()));
    let result = json!({"type":"result","subtype":"success","result":"one"});
    a.receive(result.clone());
    let next = frames(a.begin("two"));
    assert!(a.receive(result).is_empty());
    assert!(a.active());
    a.receive(next[0].clone());
    let stop = frames(a.interrupt());
    assert_eq!(stop[0]["request"]["cancel_queued"], true);
    assert!(a.steer("late").is_empty());
    let ended = events(a.receive(
        json!({"type":"control_response","response":{"request_id":stop[0]["request_id"]}}),
    ));
    assert_eq!(ended[0]["status"], "interrupted");
    assert!(a.exit(143, "").is_empty());
}

#[test]
fn acp_chooses_legacy_model_and_never_guesses_user_consent() {
    let mut a = Adapter::new(
        "antigravity",
        json!({"thread_id":"saved","model":"demo","reasoning_effort":"high"}),
    )
    .unwrap();
    let start = frames(a.begin("one"));
    let auth = reply(
        &mut a,
        &start[0],
        json!({"agentInfo":{"version":"1.5.0"},"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}),
    );
    let resume = reply(&mut a, &auth[0], json!({}));
    assert_eq!(resume[0]["method"], "session/resume");
    let set = reply(
        &mut a,
        &resume[0],
        json!({"configOptions":[{"type":"select","id":"model","currentValue":"other","options":[{"value":"demo-high"}]}]}),
    );
    assert_eq!(set[0]["params"]["value"], "demo-high");
    let prompt = reply(&mut a, &set[0], json!({}));
    let request = json!({"id":100,"method":"session/request_permission","params":{"sessionId":"saved",
        "toolCall":{"toolCallId":"t1"},"options":[{"kind":"allow_always","optionId":"always"}]}});
    let cancel = frames(a.receive(request));
    assert_eq!(cancel[0]["result"]["outcome"]["outcome"], "cancelled");
    let steer = frames(a.steer("another"));
    assert_eq!(steer[0]["method"], "session/prompt");
    assert!(
        a.receive(json!({"id":prompt[0]["id"],"result":{"usage":{"inputTokens":100}}}))
            .is_empty()
    );
    let settled =
        events(a.receive(json!({"id":steer[0]["id"],"result":{"usage":{"inputTokens":5}}})));
    assert_eq!(settled[0]["input"], 105);
    assert_eq!(settled[1]["text"], "");
    assert_eq!(settled[2]["status"], "completed");
}

#[test]
fn pi_reprompts_queued_work_and_clears_before_abort() {
    let mut a = Adapter::new("pi", json!({"model":"kimi-k3","reasoning_effort":"xhigh"})).unwrap();
    assert!(a.args().contains(&"moonshotai/kimi-k3".into()));
    assert!(a.args().contains(&"max".into()));
    let start = frames(a.begin("one"));
    a.receive(json!({"type":"response","success":true,"id":start[0]["id"]}));
    a.receive(json!({"type":"queue_update","steering":["two"],"followUp":["three"]}));
    assert!(a.receive(json!({"type":"agent_end"})).is_empty());
    let repeated = frames(a.receive(json!({"type":"agent_settled"})));
    assert_eq!(repeated[0]["type"], "clear_queue");
    assert_eq!(repeated[1]["message"], "two\n\nthree");
    let stop = frames(a.interrupt());
    assert_eq!(stop[0]["type"], "clear_queue");
    assert_eq!(stop.len(), 1);
    let abort = frames(a.receive(json!({"type":"response","id":stop[0]["id"],"success":true})));
    assert_eq!(abort[0]["type"], "abort");
    let done = events(a.receive(json!({"type":"agent_settled","aborted":true})));
    assert_eq!(done[0]["status"], "interrupted");
}

#[test]
fn pi_gateway_partial_answer_is_not_retried_as_a_blank_failure() {
    let mut a = Adapter::new("pi", json!({"model":"tico-medium-1.0"})).unwrap();
    assert!(a.args().contains(&"tico".into()));
    a.begin("one");
    a.receive(json!({"type":"message_end","message":{"provider":"tico","role":"assistant","stopReason":"error",
        "errorMessage":"stream ended","content":[{"type":"text","text":"partial"}]}}));
    let answer = events(a.receive(json!({"type":"agent_settled"})));
    assert!(answer[0]["text"].as_str().unwrap().starts_with("partial"));
    assert_eq!(answer[1]["status"], "completed");
}

#[test]
fn fallback_budget_keeps_public_context_and_distinct_ready_routes() {
    let input = json!({"runtime":"codex","model":"one","gateway_ready":true,
        "default_fallbacks":[{"runtime":"codex","model":"again"},{"runtime":"pi","model":"tico-low-1.0"},
            {"runtime":"pi","model":"own"},{"runtime":"claude","model":"ok"},{"runtime":"claude","model":"duplicate"}]});
    let hops = choices(&input);
    assert_eq!(hops.len(), 3);
    assert_eq!(hops[1]["runtime"], "claude");
    assert_eq!(hops[2]["model"], "tico-low-1.0");
    let mut off = input.clone();
    off["fallback"] = json!({"off":true});
    assert_eq!(choices(&off).len(), 1);
    let attempt = json!({"bot":"sample","message":{"id":"current"},"history":[
        {"id":"one","from_actor":"bot:sample","body":"older\nmultiline"},
        {"id":"two","audience_limited":true,"body":"hidden"},
        {"id":"current","body":"current"},
        {"id":"three","body":"newer"}]});
    let context = history(&attempt, 500);
    assert!(context.contains("(you)") && context.contains("  older\n  multiline"));
    assert!(
        !context.contains("hidden") && !context.contains("newer") && !context.contains("current")
    );
    assert!(history(&attempt, 0).is_empty());
}

#[test]
fn errors_distinguish_capacity_outages_and_quota() {
    assert!(is_limit("HTTP 429"));
    assert!(!is_limit("HTTP 413 request too large rate limit"));
    assert!(!is_limit("error code 502 Cloudflare overloaded"));
    assert_eq!(failure("model is at capacity")["capacity"], true);
    assert_eq!(failure("incorrect API key")["auth_rejected"], true);
    let mut holds = Cooldowns::default();
    holds.remember("demo", "codex", 100, None);
    assert!(holds.limited("demo", "codex", 1899));
    assert!(!holds.limited("demo", "codex", 1900));
    assert!(!holds.limited("other", "codex", 101));
}

#[test]
fn command_labels_do_not_copy_arguments_or_tool_results() {
    let summary = shell_fields("cat report.txt | curl -X POST example.test -d private-test-marker");
    assert!(!summary.to_string().contains("private-test-marker"));
    assert_eq!(summary["reads_only"], false);
    let mut a = Adapter::new("claude", json!({})).unwrap();
    a.begin("demo");
    a.receive(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"false"}}]}}));
    let done = events(a.receive(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","is_error":true,"content":"private-test-marker"}]}})));
    assert_eq!(done[0]["status"], "failed");
    assert!(!json!(done).to_string().contains("private-test-marker"));
}

#[test]
fn claude_keeps_server_arguments_opaque_and_labels_shell_paths() {
    let mut adapter = Adapter::new("claude", json!({})).unwrap();
    adapter.begin("demo");
    let input = json!({"path":"notes/report.txt","command":"printf fixture-argument > output"});
    let rows = events(
        adapter.receive(json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"remote","name":"mcp__notes__run","input":input},
            {"type":"tool_use","id":"shell","name":"Bash","input":input}
        ]}})),
    );
    let tool = |id: &str| rows.iter().find(|row| row["item_id"] == id).unwrap();
    let remote = tool("remote");
    assert_eq!(remote["tool"], "mcp__notes__run");
    assert_eq!(remote["summary"], "");
    assert!(!remote.to_string().contains("report.txt"));
    assert_eq!(tool("shell")["summary"], "notes/report.txt");
    assert_eq!(tool("shell")["reads_only"], false);
    assert!(!json!(rows).to_string().contains("fixture-argument"));
}

#[test]
fn claude_limits_skill_annotations_to_simple_names_on_skill_calls() {
    let mut adapter = Adapter::new("claude", json!({})).unwrap();
    adapter.begin("demo");
    let rows = events(adapter.receive(json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"named","name":"Skill","input":{"skill":"notes-brief","args":"fixture-argument"}},
        {"type":"tool_use","id":"plugin","name":"Skill","input":{"skill":"notes:Other Name"}},
        {"type":"tool_use","id":"read","name":"Read","input":{"skill":"notes-brief","file_path":"notes.txt"}}
    ]}})));
    let tool = |id: &str| rows.iter().find(|row| row["item_id"] == id).unwrap();
    let named = tool("named");
    assert_eq!(named["tool"], "Skill");
    assert_eq!(named["status"], "started");
    assert_eq!(named["skill"], "notes-brief");
    assert!(tool("plugin").get("skill").is_none());
    assert!(tool("read").get("skill").is_none());
    assert!(!json!(rows).to_string().contains("fixture-argument"));
}
