use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};

const REFUSAL: &str = "API Error: 400 Claude Code 2.1.70 does not support this model; version 2.1.100 or newer is required.";
const ROOT: &str = "Error: --dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons";

fn turn(version: &str) -> Adapter {
    let settings = json!({"synthetic_integrations":{"claude_version":version}});
    let mut adapter = Adapter::new("claude", settings).unwrap();
    adapter.begin("synthetic");
    adapter
}

fn failed(effects: Vec<Effect>) -> Value {
    let events: Vec<_> = effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Event(e) => Some(e),
            _ => None,
        })
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], "turn_failed");
    assert_eq!(events[1]["state"], "idle");
    events.into_iter().next().unwrap()
}

fn api(status: i64, text: &str) -> Value {
    json!({"type":"result","is_error":true,"result":text,
        "api_error_status":status,"terminal_reason":"api_error"})
}

#[test]
fn update_advice_keeps_the_refusal_and_structured_validation_wins() {
    for version in ["", "2.2.0", "wrapper 9.0.0", "2.1.99 (Claude Code)"] {
        let mut a = turn(version);
        a.receive(json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}));
        let row = failed(a.receive(api(400, REFUSAL)));
        let expected = format!(
            "Update Claude Code on this computer: version 2.1.70 cannot run this model, which needs 2.1.100 or newer. Claude Code said: {REFUSAL}"
        );
        assert_eq!(row["error"], expected);
        assert_eq!(row["class"], "validation_error");
        assert_eq!(row["code"], "unsupported_version");
        for key in ["retryable", "auth_retry", "limit"] {
            assert_eq!(row[key], false);
        }
        assert!(a.exit(1, ROOT).is_empty());
    }
}

#[test]
fn newer_local_version_points_to_a_proxy_and_wrappers_do_not_count() {
    for (local, version) in [
        ("2.1.100 (Claude Code)", "2.1.100"),
        ("wrapper 1.0.0\n2.1.101-rc1+demo (Claude Code)", "2.1.101"),
    ] {
        let mut a = turn(local);
        let text = format!("additional context\n{REFUSAL} fixture");
        let event = failed(a.receive(json!({"type":"result","is_error":true,"result":text})));
        let reason = event["error"].as_str().unwrap();
        assert!(reason.contains("proxy"));
        assert!(reason.contains("2.1.70"));
        assert!(reason.contains(version));
        assert!(reason.ends_with(&text));
        assert!(!reason.contains("Update Claude Code"));
    }
    for text in [
        "API Error: 400 malformed input",
        "API Error: 400 Claude Code 1.2 does not support this model; version 2.0.0 or newer is required.",
        "API Error: 400 Claude Code 2.1.4 does not support this model; version 2.1.8 or newer is required",
    ] {
        let row = failed(turn("").receive(api(400, text)));
        assert_eq!(row["error"], text);
        assert_eq!(row["code"], "api_error_400");
    }
}

#[test]
fn early_errors_take_precedence_over_result_then_fall_back_to_subtype() {
    let mut a = turn("");
    let result = json!({"type":"result","subtype":"error_during_execution","num_turns":0,
        "errors":["one","two"],"result":"unused","terminal_reason":"budget_exhausted"});
    let row = failed(a.receive(result));
    assert_eq!(row["error"], "one; two");
    assert_eq!(row["code"], "budget_exhausted");
    assert!(a.exit(1, ROOT).is_empty());
    let frame = json!({"type":"result","is_error":true,"subtype":"error_no_answer","errors":[]});
    assert_eq!(failed(turn("").receive(frame))["error"], "error_no_answer");
}

#[test]
fn process_exits_publish_only_a_reason_and_a_signed_code() {
    for (code, stderr, reason) in [
        (-15, "private fixture", "Process exited (signal 15)"),
        (3, "HTTP 429 canary", "Process exited (exit code 3)"),
        (2, "", "claude exited 2"),
        (0, "", "claude exited 0"),
    ] {
        let row = failed(turn("").exit(code, stderr));
        assert_eq!(row["error"], reason);
        assert_eq!(row["limit"], false);
        assert_eq!(row.get("process_exit").is_some(), code != 0);
        if code != 0 {
            assert_eq!(row["process_exit"], true);
            assert_eq!(row["exit_code"], code);
        }
        assert!(row.get("stderr_tail").is_none());
    }
}

#[test]
fn root_and_reaper_failures_never_copy_paths_or_other_lines() {
    let root = failed(turn("").exit(1, &format!("canary\n{ROOT}\ncanary")));
    assert!(root["error"].as_str().unwrap().contains("other than root"));
    assert!(!root.to_string().contains("canary"));
    let status = "tico-runner --reap: could not open status file canary: Disk quota exceeded (os error 122)\ncanary";
    let row = failed(turn("").exit(2, status));
    let reason = row["error"].as_str().unwrap();
    assert!(reason.contains("Disk quota exceeded"));
    assert_eq!(row["process_exit_detail"], reason);
    assert_eq!(row["limit"], false);
    assert!(!row.to_string().contains("canary"));
    assert!(failed(turn("").exit(3, status))["process_exit_detail"].is_null());
}

#[test]
fn authentication_marker_is_local_to_the_main_turn_and_yields_to_413() {
    for (status, parent, class) in [
        (401, Value::Null, "permission_error"),
        (401, json!("nested"), "provider_error"),
        (413, Value::Null, "validation_error"),
    ] {
        let mut a = turn("");
        a.receive(json!({"type":"assistant","error":"authentication_failed",
            "parent_tool_use_id":parent,"message":{"content":[]}}));
        let event = failed(a.receive(api(status, "refused")));
        assert_eq!(event["class"], class);
        assert_eq!(event["auth_retry"], false);
        assert_eq!(event["auth_rejected"] == true, class == "permission_error");
    }
    let mut a = turn("");
    a.receive(json!({"type":"assistant","error":"authentication_failed","message":{}}));
    let row = failed(a.receive(api(401, "Another Claude Code process is refreshing")));
    assert_eq!(row["auth_retry"], true);
    assert!(row.get("auth_rejected").is_none());
}

#[test]
fn gateway_cooldown_uses_either_result_or_errors_and_checks_bounds() {
    for (status, text, seconds) in [
        (429, "retry (reset after 1h30m)", 5400),
        (429, "", 45),
        (503, "[429] \"rate_limit_error\" (reset after 1m 5s)", 65),
    ] {
        let mut result = api(status, text);
        result["errors"] = json!(["rejected (reset after 45s)"]);
        let before = chrono::Utc::now().timestamp();
        let row = failed(turn("").receive(result));
        assert_eq!(row["code"], "api_error_429");
        assert_eq!(row["retryable"], true);
        let reset = chrono::DateTime::parse_from_rfc3339(row["resets_at"].as_str().unwrap())
            .unwrap()
            .timestamp();
        assert!((before..=chrono::Utc::now().timestamp()).contains(&(reset - seconds)));
    }
    for delay in ["0s", "193h", "9999999999999999999h"] {
        let text = format!("rejected (reset after {delay})");
        assert!(failed(turn("").receive(api(429, &text)))["resets_at"].is_null());
    }
}

#[test]
fn only_overload_marks_capacity_and_an_oversize_request_is_final() {
    for status in [402, 429, 529] {
        let row = failed(turn("").receive(api(status, "refused")));
        assert_eq!(row["limit"], true);
        assert_eq!(row["capacity"] == true, status == 529);
        assert_eq!(row["code"], format!("api_error_{status}"));
    }
    let row = failed(turn("").receive(api(413, "rate_limit_error")));
    assert_eq!(row["code"], "request_too_large");
    assert_eq!(row["retryable"], false);
    assert_eq!(row["limit"], false);
}
