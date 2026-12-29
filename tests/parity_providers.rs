use runner_rust::providers::{
    Adapter, Effect, edge_summary, failure, is_auth_rejected, is_auth_retryable, is_capacity,
    is_edge_outage, is_limit, is_login_changed, output_style, verbosity,
};
use serde_json::{Value, json};

const CLOUDFLARE_502: &str = r#"502 {"title":"Error 502: Bad gateway","status":502,"detail":"Synthetic origin overloaded","ray_id":"0123456789abcdef","zone":"edge.example.invalid","cloudflare_error":true,"retryable":true,"retry_after":60}"#;

fn writes(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Write(msg) => Some(msg),
            _ => None,
        })
        .collect()
}

fn events(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Event(ev) => Some(ev),
            _ => None,
        })
        .collect()
}

#[test]
fn codex_dead_refresh_tokens_are_auth_rejected_and_not_retryable_except_login_changed() {
    for dead in [
        "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.",
        "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again.",
        "Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again.",
        "Your access token could not be refreshed. Please log out and sign in again.",
        "Your authentication session could not be refreshed automatically. Please log out and sign in again.",
        "Codex account has no refresh token; sign in again",
    ] {
        assert!(is_auth_rejected(dead), "{dead}");
        assert!(!is_auth_retryable(dead), "{dead}");
        let classified = failure(dead);
        assert_eq!(classified["auth_rejected"], true, "{dead}");
        assert_eq!(classified["class"], "permission_error", "{dead}");
        assert_eq!(classified["code"], "authentication_failed", "{dead}");
        assert_eq!(classified["retryable"], false, "{dead}");
    }
    let switched = "Your access token could not be refreshed because you have since logged out or signed in to another account. Please sign in again.";
    assert!(is_login_changed(switched));
    assert!(!is_auth_rejected(switched));
    assert_ne!(failure(switched)["auth_rejected"], true);
}

#[test]
fn failure_classifiers_match_limit_capacity_and_cloudflare_edge_outage() {
    assert!(is_limit("You've hit your usage limit"));
    assert!(is_limit(
        "You've hit your session limit · resets 12:40am (UTC)"
    ));
    assert!(is_limit("HTTP 503 overloaded"));
    assert!(!is_limit("all good"));

    // A Cloudflare 502 page mentions "overloaded" in boilerplate: outage, not limit or capacity.
    assert!(is_edge_outage(CLOUDFLARE_502));
    assert!(!is_limit(CLOUDFLARE_502));
    assert!(!is_capacity(CLOUDFLARE_502));
    assert_eq!(
        edge_summary(CLOUDFLARE_502).as_deref(),
        Some("502 Bad gateway from edge.example.invalid (Cloudflare ray 0123456789abcdef)")
    );
    assert_eq!(edge_summary("HTTP 503 overloaded"), None);
    let edge = failure(CLOUDFLARE_502);
    assert_eq!(edge["class"], "transport_error");
    assert_eq!(edge["code"], "edge_outage");
    assert_eq!(edge["limit"], false);
    assert_eq!(edge["retryable"], true);

    assert!(is_limit(
        "Claude AI monthly spend limit reached. Raise it in your account settings."
    ));
    assert!(is_limit(
        "API error 429: Subscription quota exhausted. Your usage window resets at 2026-10-19T00:00:00Z. (rate_limit_error)"
    ));
    assert!(!is_limit("Draft the monthly spend report"));
    assert!(is_limit(
        "Quota exceeded. Check your plan and billing details."
    ));
    assert!(is_limit(
        "You exceeded your current quota, please check your plan and billing details. (insufficient_quota)"
    ));
    assert!(is_limit(
        r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota"}}"#
    ));
    assert!(!is_limit("Raise the storage quota for the team drive"));
    assert!(!is_limit("Quota: 40 of 100 seats used"));
    assert!(!is_limit(
        "write /tmp/out: Disk quota exceeded (os error 122)"
    ));

    assert!(is_limit(
        "Selected model is at capacity. Please try a different model."
    ));
    assert!(is_capacity(
        "Selected model is at capacity. Please try a different model."
    ));
    assert!(!is_capacity(
        "API error 429: Subscription quota exhausted. Your usage window resets at 2026-10-19T00:00:00Z."
    ));
}

#[test]
fn output_style_and_verbosity_normalize_valid_values_and_drop_defaults_or_invalid() {
    assert_eq!(
        output_style(&json!({"output_style": "Concise"})).as_deref(),
        Some("Concise")
    );
    assert_eq!(
        verbosity(&json!({"verbosity": "low"})).as_deref(),
        Some("low")
    );
    assert_eq!(
        verbosity(&json!({"verbosity": "HIGH"})).as_deref(),
        Some("high")
    );
    for none in [
        json!({}),
        json!({"output_style": null}),
        json!({"output_style": "Default"}),
        json!({"output_style": " "}),
        json!({"output_style": 3}),
    ] {
        assert_eq!(output_style(&none), None, "{none}");
    }
    for none in [
        json!({}),
        json!({"verbosity": null}),
        json!({"verbosity": "loud"}),
        json!({"verbosity": 1}),
    ] {
        assert_eq!(verbosity(&none), None, "{none}");
    }

    // Verify Codex normalizes "HIGH" -> "high" and omits invalid "loud".
    let mut high = Adapter::new("codex", json!({"verbosity": "HIGH"})).unwrap();
    high.begin("hi");
    let open_high = writes(high.receive(json!({"id": 1, "result": {}})));
    let config = |frames: &[Value]| {
        frames
            .iter()
            .find(|f| f["method"] == "thread/start")
            .expect("missing thread/start")["params"]["config"]
            .clone()
    };
    assert_eq!(config(&open_high)["model_verbosity"], "high");

    let mut invalid = Adapter::new("codex", json!({"verbosity": "loud"})).unwrap();
    invalid.begin("hi");
    let open_invalid = writes(invalid.receive(json!({"id": 1, "result": {}})));
    assert!(config(&open_invalid).get("model_verbosity").is_none());

    // Verify Claude includes Concise and omits Default/blank output styles.
    let concise = Adapter::new("claude", json!({"output_style": "Concise"})).unwrap();
    let args = concise.args();
    let settings = &args[args.iter().position(|a| a == "--settings").unwrap() + 1];
    assert!(
        settings.contains(r#""outputStyle": "Concise""#),
        "{settings}"
    );

    let default = Adapter::new("claude", json!({"output_style": "Default"})).unwrap();
    let args = default.args();
    let settings = &args[args.iter().position(|a| a == "--settings").unwrap() + 1];
    assert!(!settings.contains("outputStyle"), "{settings}");
}

#[test]
fn pi_args_passes_company_skills_root_without_duplicating_skill_roots() {
    let without = Adapter::new("pi", json!({})).unwrap().args();
    assert!(!without.contains(&"--skill".to_owned()));

    let with_company = Adapter::new(
        "pi",
        json!({"company_skills": "/state/skill-sessions/ops-1"}),
    )
    .unwrap()
    .args();
    assert_eq!(
        &with_company[without.len()..],
        ["--skill", "/state/skill-sessions/ops-1/.claude/skills"]
    );

    // If configure_skills already populated skill_roots with the same path, do not duplicate it.
    let dedup = Adapter::new(
        "pi",
        json!({
            "company_skills": "/state/skill-sessions/ops-1",
            "skill_roots": ["/state/skill-sessions/ops-1/.claude/skills"]
        }),
    )
    .unwrap()
    .args();
    assert_eq!(
        dedup.iter().filter(|arg| arg.as_str() == "--skill").count(),
        1
    );
}

fn open_acp_session(adapter: &mut Adapter, sid: &str) {
    let init = writes(adapter.begin("hello"));
    let init_id = init[0]["id"].as_u64().unwrap();
    let auth = writes(adapter.receive(json!({
        "id": init_id,
        "result": {"agentInfo": {"version": "1.5.0"}, "agentCapabilities": {}}
    })));
    let auth_id = auth[0]["id"].as_u64().unwrap();
    let open = writes(adapter.receive(json!({"id": auth_id, "result": {}})));
    let open_id = open[0]["id"].as_u64().unwrap();
    let _prompt = writes(adapter.receive(json!({
        "id": open_id,
        "result": {"sessionId": sid, "configOptions": []}
    })));
}

#[test]
fn acp_reader_skips_blank_lines_keeps_text_and_classifies_frames() {
    let mut adapter = Adapter::new("antigravity", json!({})).unwrap();
    open_acp_session(&mut adapter, "s-1");

    // Blank lines and non-JSON banner lines produce no fake reply; non-JSON text is retained
    // for diagnostics if the process exits abnormally.
    assert!(adapter.line("").is_empty());
    assert!(adapter.line("   ").is_empty());
    assert!(adapter.line("Open the following link").is_empty());
    assert!(adapter.line("{\"half\":").is_empty());

    // Notification with explicit null id is still handled as a session/update notification.
    let update = events(adapter.line(
        r#"{"jsonrpc":"2.0","id":null,"method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"ok"}}}}"#,
    ));
    assert_eq!(update.len(), 1);
    assert_eq!(update[0]["kind"], "delta");
    assert_eq!(update[0]["text"], "ok");

    // Response carrying both error and result treats error as authoritative.
    let mut failing = Adapter::new("antigravity", json!({})).unwrap();
    let init = writes(failing.begin("hello"));
    let init_id = init[0]["id"].as_u64().unwrap();
    let evs = events(failing.receive(json!({
        "id": init_id,
        "error": {"code": -32603, "message": "boom"},
        "result": {}
    })));
    assert!(evs.iter().any(|e| e["kind"] == "turn_failed"));

    // Non-JSON text buffered before EOF is surfaced in the exit failure diagnostic.
    let exit_evs = events(adapter.exit(1, ""));
    let failed = exit_evs
        .iter()
        .find(|e| e["kind"] == "turn_failed")
        .unwrap();
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("Open the following link"),
        "{failed}"
    );
}

#[test]
fn acp_permission_requests_only_approve_allow_once_and_never_approve_questions() {
    let mut adapter = Adapter::new("antigravity", json!({})).unwrap();
    open_acp_session(&mut adapter, "s-1");

    // allow_once wins over allow_always.
    let allow_once = writes(adapter.receive(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "session/request_permission",
        "params": {
            "sessionId": "s-1",
            "toolCall": {"toolCallId": "call_1", "title": "Run ls"},
            "options": [
                {"kind": "allow_once", "optionId": "once"},
                {"kind": "allow_always", "optionId": "always"}
            ]
        }
    })));
    assert_eq!(
        allow_once[0],
        json!({"jsonrpc": "2.0", "id": 7, "result": {"outcome": {"outcome": "selected", "optionId": "once"}}})
    );

    // allow_always alone is cancelled; empty optionId is cancelled; wrong session is cancelled.
    for (id, params) in [
        (
            8,
            json!({
                "sessionId": "s-1",
                "options": [
                    {"kind": "allow_always", "optionId": "always"},
                    {"kind": "reject_once", "optionId": "no"}
                ]
            }),
        ),
        (
            9,
            json!({
                "sessionId": "s-1",
                "options": [{"kind": "allow_once", "optionId": ""}]
            }),
        ),
        (
            10,
            json!({
                "sessionId": "other-session",
                "options": [{"kind": "allow_once", "optionId": "once"}]
            }),
        ),
    ] {
        let reply = writes(adapter.receive(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": params
        })));
        assert_eq!(
            reply[0],
            json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
        );
    }

    // Unsupported client request returns JSON-RPC -32601.
    let unsupported = writes(adapter.receive(json!({
        "jsonrpc": "2.0",
        "id": "x",
        "method": "fs/read_text_file",
        "params": {}
    })));
    assert_eq!(
        unsupported[0],
        json!({"jsonrpc": "2.0", "id": "x", "error": {"code": -32601, "message": "unsupported client request"}})
    );

    // Agent questions (interaction_ toolCallId and elicitation) are never approved.
    let asked_effects = adapter.receive(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "session/request_permission",
        "params": {
            "sessionId": "s-1",
            "toolCall": {"toolCallId": "interaction_1", "title": "Which branch should I use?"},
            "options": [
                {"kind": "allow_once", "optionId": "main", "name": "main"},
                {"kind": "allow_always", "optionId": "dev", "name": "dev"}
            ]
        }
    }));
    let asked_writes = writes(
        asked_effects
            .iter()
            .filter_map(|e| match e {
                Effect::Write(v) => Some(Effect::Write(v.clone())),
                _ => None,
            })
            .collect(),
    );
    let asked_events = events(asked_effects);
    assert_eq!(
        asked_writes[0],
        json!({"jsonrpc": "2.0", "id": 11, "result": {"outcome": {"outcome": "cancelled"}}})
    );
    assert!(asked_events.iter().any(|e| {
        e["kind"] == "delta"
            && e["text"]
                .as_str()
                .unwrap()
                .contains("Which branch should I use? (choices: main, dev)")
    }));

    let form_effects = adapter.receive(json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "elicitation/create",
        "params": {
            "sessionId": "s-1",
            "mode": "form",
            "message": "2 questions",
            "requestedSchema": {
                "properties": {
                    "a": {"title": "Ship today?"},
                    "b": {"title": "Who reviews?"}
                }
            }
        }
    }));
    let form_writes = writes(
        form_effects
            .iter()
            .filter_map(|e| match e {
                Effect::Write(v) => Some(Effect::Write(v.clone())),
                _ => None,
            })
            .collect(),
    );
    let form_events = events(form_effects);
    assert_eq!(
        form_writes[0],
        json!({"jsonrpc": "2.0", "id": 12, "result": {"action": "cancel"}})
    );
    assert!(form_events.iter().any(|e| {
        e["kind"] == "delta"
            && e["text"].as_str().unwrap().contains("Ship today?")
            && e["text"].as_str().unwrap().contains("Who reviews?")
    }));
}

#[test]
fn acp_resume_follows_agent_capabilities_and_cancel_writes_once() {
    let method_for = |caps: Value| -> String {
        let mut a = Adapter::new("antigravity", json!({"thread_id": "saved-1"})).unwrap();
        let init = writes(a.begin("continue"));
        let auth = writes(a.receive(json!({
            "id": init[0]["id"],
            "result": {"agentCapabilities": caps}
        })));
        let open = writes(a.receive(json!({"id": auth[0]["id"], "result": {}})));
        open[0]["method"].as_str().unwrap().to_owned()
    };

    assert_eq!(
        method_for(json!({"sessionCapabilities": {"resume": {}}, "loadSession": true})),
        "session/resume"
    );
    assert_eq!(method_for(json!({"loadSession": true})), "session/load");
    assert_eq!(method_for(json!({"loadSession": "yes"})), "session/new");
    assert_eq!(method_for(json!({})), "session/new");

    // Cancel is written once for a live connected session, ignored on repeat, and shutdown terminates.
    let mut live = Adapter::new("antigravity", json!({})).unwrap();
    open_acp_session(&mut live, "s-cancel");
    let first_cancel = writes(live.interrupt());
    assert_eq!(
        first_cancel,
        vec![
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "s-cancel"}})
        ]
    );
    assert!(live.interrupt().is_empty());
    let stop = live.shutdown();
    assert!(stop.contains(&Effect::Close) && stop.contains(&Effect::Terminate));

    // Before the session connects, interrupt closes immediately without writing session/cancel.
    let mut unconnected = Adapter::new("antigravity", json!({})).unwrap();
    unconnected.begin("hi");
    let early = unconnected.interrupt();
    assert!(early.contains(&Effect::Close) && early.contains(&Effect::Terminate));
    assert!(writes(early).is_empty());
}

#[test]
fn acp_efforts_default_to_high_and_strip_trailing_effort_suffix() {
    // Invalid effort is rejected immediately before initialize.
    let mut bad = Adapter::new("antigravity", json!({"effort": "very high"})).unwrap();
    let bad_evs = events(bad.begin("hi"));
    assert!(
        bad_evs.iter().any(|e| e["kind"] == "turn_failed"
            && e["error"]
                .as_str()
                .unwrap()
                .contains("Unsupported Antigravity effort")),
        "{bad_evs:?}"
    );

    let drive_select = |settings: Value, config_options: Value| -> Vec<Effect> {
        let mut a = Adapter::new("antigravity", settings).unwrap();
        let init = writes(a.begin("hi"));
        let auth = writes(a.receive(json!({
            "id": init[0]["id"],
            "result": {"agentCapabilities": {}}
        })));
        let open = writes(a.receive(json!({"id": auth[0]["id"], "result": {}})));
        a.receive(json!({
            "id": open[0]["id"],
            "result": {"sessionId": "s-1", "configOptions": config_options}
        }))
    };

    let options = json!([
        {
            "id": "model",
            "type": "select",
            "currentValue": "gemini-4-neon",
            "options": [
                {
                    "group": "g",
                    "name": "Gemini",
                    "options": [
                        {"value": "gemini-4-neon"},
                        {"value": "gemini-4-hydrogen"},
                        {"value": "gemini-helium"}
                    ]
                }
            ]
        },
        {
            "id": "thinking_level",
            "category": "thought_level",
            "type": "select",
            "currentValue": "low",
            "options": [
                {"value": "low"},
                {"value": "high"},
                {"value": "xhigh"},
                {"value": "ultra"}
            ]
        }
    ]);

    // Default model with explicit xhigh effort sets thinking_level to xhigh.
    let xhigh = writes(drive_select(json!({"effort": "xhigh"}), options.clone()));
    assert_eq!(xhigh[0]["method"], "session/set_config_option");
    assert_eq!(xhigh[0]["params"]["configId"], "thinking_level");
    assert_eq!(xhigh[0]["params"]["value"], "xhigh");

    // Trailing custom effort suffix matches effort ("gemini-helium-ultra" + "ultra" -> "gemini-helium").
    let newer = writes(drive_select(
        json!({"model": "gemini-helium-ultra", "effort": "ultra"}),
        options.clone(),
    ));
    assert_eq!(newer[0]["method"], "session/set_config_option");
    assert_eq!(newer[0]["params"]["configId"], "model");
    assert_eq!(newer[0]["params"]["value"], "gemini-helium");

    // Trailing known suffix with no explicit effort defaults effort to "high" and selects base model.
    let named = writes(drive_select(
        json!({"model": "gemini-4-hydrogen-low"}),
        options.clone(),
    ));
    assert_eq!(named[0]["method"], "session/set_config_option");
    assert_eq!(named[0]["params"]["configId"], "model");
    assert_eq!(named[0]["params"]["value"], "gemini-4-hydrogen");

    // Unknown model fails selection cleanly.
    let missing = events(drive_select(json!({"model": "gemini-9"}), options));
    assert!(missing.iter().any(
        |e| e["kind"] == "turn_failed" && e["error"].as_str().unwrap().contains("unavailable")
    ));

    // Legacy model id carrying effort suffix is selected when offered.
    let legacy = json!([{
        "id": "model",
        "type": "select",
        "currentValue": "other",
        "options": [{"value": "gemini-4-neon-low"}]
    }]);
    let picked = writes(drive_select(
        json!({"model": "gemini-4-neon", "effort": "low"}),
        legacy,
    ));
    assert_eq!(picked[0]["params"]["value"], "gemini-4-neon-low");
}
