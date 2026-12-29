//! What ends an Antigravity turn, and how the failure is classified. Every
//! frame, step and link here is synthetic. No provider process runs.
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use std::time::Duration;

const PROMPT: &str = "Open the following link to authenticate the ACP server: ";
const LINK: &str =
    "https://accounts.google.com/fixture?flow=opaque-0123456789abcdefghijklmnopqrstuv";
const QUOTA: &str = "Antigravity usage limit: you have reached your Antigravity quota for this period (QUOTA_EXHAUSTED)";
const MISSING: &str = "Error 404, Message: Fixture was not found., Status: NOT_FOUND, Details: []";

fn opening(config: Value) -> Adapter {
    let mut a = Adapter::new("agy", config).unwrap();
    a.begin("hello");
    a.receive(json!({"id":1,"result":{"agentInfo":{"version":"1.5.2"}}}));
    a
}

fn running(mut config: Value) -> Adapter {
    config["synthetic_case"] = json!("acp-steps");
    let mut a = opening(config);
    a.receive(json!({"id":2,"result":{}}));
    let batch = a.receive(json!({"id":3,"result":{"sessionId":"demo"}}));
    assert_eq!(prompted(&batch), Some((4, "hello")));
    a
}

fn prompted(batch: &[Effect]) -> Option<(u64, &str)> {
    batch.iter().find_map(|effect| match effect {
        Effect::Write(frame) if frame["method"] == "session/prompt" => {
            assert_eq!(frame["params"]["sessionId"], "demo");
            Some((
                frame["id"].as_u64()?,
                frame["params"]["prompt"][0]["text"].as_str()?,
            ))
        }
        _ => None,
    })
}

fn update(a: &mut Adapter, update: Value) -> Vec<Effect> {
    a.receive(json!({"method":"session/update","params":{"sessionId":"demo","update":update}}))
}

fn say(a: &mut Adapter, text: &str) {
    let batch = update(
        a,
        json!({"sessionUpdate":"agent_message_chunk","content":{"text":text}}),
    );
    assert!(find(&batch, "delta").is_some());
}

fn step(a: &mut Adapter, kind: i64, text: &str) {
    let batch = update(
        a,
        json!({"sessionUpdate":"fixture_step","step":kind,"text":text}),
    );
    assert!(batch.is_empty());
}

fn end(a: &mut Adapter, id: u64, stop: &str) -> Vec<Effect> {
    a.receive(json!({"id":id,"result":{"stopReason":stop}}))
}

fn find<'a>(batch: &'a [Effect], kind: &str) -> Option<&'a Value> {
    batch.iter().find_map(|effect| match effect {
        Effect::Event(event) if event["kind"] == kind => Some(event),
        _ => None,
    })
}

fn failed(batch: &[Effect]) -> &Value {
    assert!(find(batch, "message").is_none());
    assert!(find(batch, "turn_completed").is_none());
    find(batch, "turn_failed").expect("a failed turn")
}

fn unclassified(event: &Value) {
    for field in ["class", "code", "retryable", "resets_at", "verify_url"] {
        assert!(event.get(field).is_none(), "{field}");
    }
}

fn recorded(text: &str, stop: &str) -> Value {
    let mut a = running(json!({}));
    step(&mut a, 17, text);
    failed(&end(&mut a, 4, stop)).clone()
}

fn resets_in(event: &Value, seconds: i64, before: i64) {
    let raw = event["resets_at"].as_str().unwrap();
    assert!(raw.ends_with('Z') && raw.len() == 20, "{raw}");
    let at = chrono::DateTime::parse_from_rfc3339(raw)
        .unwrap()
        .timestamp();
    let latest = chrono::Utc::now().timestamp() + seconds + 1;
    assert!((before + seconds..=latest).contains(&at), "{raw}");
}

#[test]
fn the_sign_in_prompt_ends_a_google_account_turn_at_any_stage() {
    let prompt = format!("{PROMPT}{LINK}");
    for connected in [false, true] {
        let mut a = if connected {
            running(json!({}))
        } else {
            opening(json!({}))
        };
        assert!(a.line("Synthetic banner").is_empty());
        let batch = a.line(&prompt);
        let event = failed(&batch);
        assert_eq!(
            event["error"],
            "Antigravity stream failed: Authentication required: Antigravity asked for a Google sign-in in a browser: Synthetic banner"
        );
        assert_eq!(event["limit"], false);
        unclassified(event);
        assert!(matches!(
            &batch[batch.len() - 2..],
            [Effect::Close, Effect::Terminate]
        ));
        assert!(!format!("{batch:?}").contains("accounts.google"));
        assert!(!a.active());
        assert!(a.line(&prompt).is_empty());
        assert!(a.exit(1, "").is_empty());
    }
}

#[test]
fn ordinary_links_and_other_sign_in_methods_do_not_end_the_turn() {
    let prompt = format!("{PROMPT}{LINK}");
    for method in ["gemini-api-key", "agent-platform"] {
        let mut a = running(json!({"auth_method":method}));
        assert!(a.line(&prompt).is_empty());
        assert!(a.active());
        let gone = a.exit(3, "");
        assert_eq!(failed(&gone)["error"], "Process exited (exit code 3)");
    }
    let mut a = running(json!({}));
    for line in [
        "Release notes https://accounts.google.com/fixture",
        "Open the following link to read more: https://fixture.example/a",
        &format!("log: {prompt}"),
        &format!("> {prompt}"),
    ] {
        assert!(a.line(line).is_empty(), "{line}");
        assert!(a.active());
    }
    // The model can quote the prompt. Reply text is never a sign-in.
    say(&mut a, &prompt);
    let done = end(&mut a, 4, "end_turn");
    assert_eq!(find(&done, "message").unwrap()["text"], prompt);
    assert!(find(&done, "turn_failed").is_none());
}

#[test]
fn refused_requests_name_a_missing_sign_in_but_not_a_network_fault() {
    let refuse = |error: Value| {
        let mut a = opening(json!({}));
        let batch = a.receive(json!({"id":2,"error":error}));
        failed(&batch).clone()
    };
    for error in [
        json!({"code":-32000,"message":"Not here"}),
        json!({"code":-32603,"message":"No browser is available here"}),
    ] {
        let event = refuse(error);
        let text = event["error"].as_str().unwrap();
        assert!(text.starts_with("Authentication required: "), "{text}");
        assert_eq!(event["class"], "permission_error");
        assert_eq!(event["code"], "authentication_failed");
        assert_eq!(event["limit"], false);
    }
    for detail in [
        json!({"detail":"dial tcp: lookup oauth2.googleapis.com: no such host"}),
        json!("oauth2: cannot fetch token: 503 Service Unavailable"),
    ] {
        let event =
            refuse(json!({"code":-32000,"message":"Authentication required","data":detail}));
        assert_eq!(
            event["error"],
            "Antigravity could not reach Google (network error)"
        );
        assert_eq!(event["limit"], false);
        assert_ne!(event["class"], "permission_error");
    }
    let local = refuse(json!({"code":-32603,
        "message":"MCP server failed: dial tcp 127.0.0.1:9: connection refused"}));
    let text = local["error"].as_str().unwrap();
    assert!(text.starts_with("MCP server failed"), "{text}");
    let hidden = refuse(json!({"code":-32603,"message":"Internal error",
        "data":{"note":"opaque-detail","reason":"QUOTA_EXHAUSTED"}}));
    assert_eq!(hidden["error"], "Antigravity usage limit: Internal error");
    assert_eq!(hidden["code"], "api_error_429");
    let denied = refuse(json!({"code":-32603,
        "message":"Error 401, Message: Fixture refused., Status: UNAUTHENTICATED"}));
    assert_eq!(denied["code"], "api_error_401");
    assert_eq!(denied["limit"], false);
}

#[test]
fn the_last_recorded_step_can_fail_a_normal_end() {
    let busy = "Error 503, Message: The model is overloaded., Status: UNAVAILABLE, Details: []\ngoroutine 1";
    let event = recorded(busy, "end_turn");
    assert_eq!(
        event["error"],
        "Antigravity stopped this turn: HTTP 503 UNAVAILABLE: The model is overloaded."
    );
    unclassified(&event);
    // A model at capacity can move to a fallback without holding the login.
    assert_eq!(
        (&event["limit"], &event["capacity"]),
        (&json!(true), &json!(true))
    );

    let event = recorded("Error 500, Message: Broken., Status: INTERNAL", "end_turn");
    assert_eq!(event["limit"], false);
    unclassified(&event);
    let event = recorded("opaque fixture", "end_turn");
    assert_eq!(
        event["error"],
        "Antigravity stopped this turn because of an error"
    );
    // The reported cancellation was not asked for, so its cause still counts.
    assert_eq!(recorded(busy, "cancelled")["limit"], true);

    let mut a = running(json!({}));
    step(&mut a, 17, busy);
    step(&mut a, 15, "recovered");
    say(&mut a, "fine");
    assert_eq!(
        find(&end(&mut a, 4, "end_turn"), "message").unwrap()["text"],
        "fine"
    );
    // The next turn starts from its own checkpoint.
    let batch = a.begin("again");
    assert_eq!(prompted(&batch), Some((5, "again")));
    let done = end(&mut a, 5, "end_turn");
    assert_eq!(
        find(&done, "turn_completed").unwrap()["status"],
        "completed"
    );
}

#[test]
fn an_account_to_verify_keeps_its_link_in_a_separate_field() {
    let body = json!({"error":{"code":403,"status":"PERMISSION_DENIED","message":"Verify {",
        "details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo",
            "reason":"VALIDATION_REQUIRED","domain":"cloudcode-pa.googleapis.com",
            "metadata":{"validation_url":LINK}}]}});
    let text = format!("PERMISSION_DENIED (code 403): Verify.\n{body:#}\ngoroutine 1");
    for stop in ["end_turn", "refusal"] {
        let event = recorded(&text, stop);
        let error = event["error"].as_str().unwrap();
        assert!(error.starts_with("Authentication required: verify the Google account"));
        assert!(error.ends_with("(VALIDATION_REQUIRED)") && !error.contains("http"));
        assert_eq!(event["verify_url"], LINK);
        assert_eq!(event["auth_rejected"], true);
        assert_eq!(event["limit"], false);
    }
    // A link holding a configured value is dropped, not half masked.
    let mut a = running(json!({"env":{"FIXTURE_TOKEN":"opaque-0123456789"}}));
    step(&mut a, 17, &text);
    assert_eq!(failed(&end(&mut a, 4, "end_turn"))["verify_url"], "");
}

#[test]
fn an_answer_lost_to_a_404_is_continued_once() {
    let lost = |a: &mut Adapter| {
        say(a, "first");
        step(a, 15, "");
        step(a, 17, MISSING);
        let batch = end(a, 4, "end_turn");
        assert_eq!(prompted(&batch), Some((5, "continue")));
        assert_eq!(batch.len(), 1);
        assert!(a.active());
    };
    let mut a = running(json!({}));
    lost(&mut a);
    say(&mut a, "second");
    let done = end(&mut a, 5, "end_turn");
    assert_eq!(find(&done, "message").unwrap()["text"], "first\n\nsecond");

    let plain = "Antigravity stopped this turn: HTTP 404 NOT_FOUND: Fixture was not found.";
    for answered in [false, true] {
        let mut a = running(json!({}));
        lost(&mut a);
        if answered {
            step(&mut a, 15, "");
        }
        step(&mut a, 17, MISSING);
        let batch = end(&mut a, 5, "end_turn");
        assert!(prompted(&batch).is_none());
        assert_eq!(failed(&batch)["error"], plain);
    }
    // No answer yet means that this account cannot use the model.
    let event = recorded(MISSING, "end_turn");
    assert_eq!(
        event["error"],
        "Antigravity stopped this turn: HTTP 404 NOT_FOUND: the model is unknown or not allowed for this account: Fixture was not found."
    );
}

#[test]
fn a_continued_turn_reports_the_usage_of_both_prompts_once() {
    let usage = |input: u64, output: u64| {
        json!({"stopReason":"end_turn",
        "usage":{"inputTokens":input,"outputTokens":output}})
    };
    for (ending, expected) in [
        ("answer", (120, 10)),
        ("again", (120, 10)),
        ("refused", (100, 7)),
        ("exit", (100, 7)),
        ("stop", (100, 7)),
    ] {
        let mut a = running(json!({}));
        step(&mut a, 15, "");
        step(&mut a, 17, MISSING);
        let first = a.receive(json!({"id":4,"result":usage(100, 7)}));
        assert!(find(&first, "tokens").is_none());
        let batch = match ending {
            "refused" => a.receive(json!({"id":5,"error":{"message":"Fixture unavailable"}})),
            "exit" => a.exit(1, ""),
            "stop" => {
                a.interrupt();
                end(&mut a, 5, "cancelled")
            }
            _ => {
                if ending == "again" {
                    step(&mut a, 17, MISSING);
                }
                a.receive(json!({"id":5,"result":usage(20, 3)}))
            }
        };
        let rows: Vec<_> = batch
            .iter()
            .filter_map(|effect| match effect {
                Effect::Event(e) if e["kind"] == "tokens" => {
                    Some((e["input"].as_u64().unwrap(), e["output"].as_u64().unwrap()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(rows, [expected], "{ending}");
        let kind = if matches!(ending, "answer" | "stop") {
            "turn_completed"
        } else {
            "turn_failed"
        };
        assert!(find(&batch, kind).is_some(), "{ending}");
    }
}

#[test]
fn a_requested_stop_is_neither_continued_nor_turned_into_a_failure() {
    for text in [
        MISSING,
        "Error 429, Message: Slow., Status: RESOURCE_EXHAUSTED",
    ] {
        for stop in ["end_turn", "cancelled"] {
            let mut a = running(json!({}));
            step(&mut a, 15, "");
            step(&mut a, 17, text);
            let cancel = a.interrupt();
            assert!(matches!(&cancel[..], [Effect::Write(frame)]
                if frame["method"] == "session/cancel"));
            // A sign-in prompt that crosses the stop changes nothing.
            assert!(a.line(&format!("{PROMPT}{LINK}")).is_empty());
            let done = end(&mut a, 4, stop);
            assert!(prompted(&done).is_none() && find(&done, "turn_failed").is_none());
            assert_eq!(
                find(&done, "turn_completed").unwrap()["status"],
                "interrupted"
            );
        }
        // The answer arrived and a schedule still holds the turn open.
        let mut a = running(json!({}));
        update(
            &mut a,
            json!({"sessionUpdate":"tool_call","toolCallId":"alarm","title":"Run schedule"}),
        );
        step(&mut a, 15, "");
        step(&mut a, 17, text);
        assert!(end(&mut a, 4, "end_turn").is_empty());
        let done = a.interrupt();
        assert!(prompted(&done).is_none() && find(&done, "turn_failed").is_none());
        assert_eq!(
            find(&done, "turn_completed").unwrap()["status"],
            "interrupted"
        );
    }
}

#[test]
fn a_recorded_quota_keeps_the_most_specific_reset() {
    let before = chrono::Utc::now().timestamp();
    for (details, seconds) in [
        (
            "[quotaResetDelay:3600s retryDelay:42s reason:QUOTA_EXHAUSTED]",
            3600,
        ),
        (
            "[quotaResetDelay:0s retryDelay:60s reason:QUOTA_EXHAUSTED]",
            60,
        ),
        (
            "[quotaResetTimeStamp:2020-01-01T00:00:00Z quotaResetDelay:90s reason:QUOTA_EXHAUSTED]",
            90,
        ),
        (
            r#"{"reason": "QUOTA_EXHAUSTED", "quotaResetDelay": "3600s"}"#,
            3600,
        ),
        (r#"{"reason":"QUOTA_EXHAUSTED","retryDelay":"42s"}"#, 42),
    ] {
        let event = recorded(details, "end_turn");
        resets_in(&event, seconds, before);
        let at = event["resets_at"].as_str().unwrap();
        assert_eq!(event["error"], format!("{QUOTA}; it resets at {at}"));
        assert_eq!(event["code"], "api_error_429");
    }
    let at = (chrono::Utc::now() + chrono::Duration::hours(2))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let text = format!(
        r#"{{"quotaResetDelay":"9s","quotaResetTimeStamp":"{at}","reason":"QUOTA_EXHAUSTED"}}"#
    );
    assert_eq!(recorded(&text, "end_turn")["resets_at"], at);

    let named = "RESOURCE_EXHAUSTED (code 429): You have exhausted your capacity on this model. Resets in 4m42s.";
    let event = recorded(named, "refusal");
    resets_in(&event, 282, before);
    assert!(event["error"].as_str().unwrap().starts_with(QUOTA));

    let slow = "Error 429, Message: Too many requests., Status: RESOURCE_EXHAUSTED, Details: [retryDelay:30s quotaResetTimeStamp:2026-13-45T99:00:00Z]";
    let event = recorded(slow, "end_turn");
    resets_in(&event, 30, before);
    assert!(event["error"].as_str().unwrap().starts_with(
        "Antigravity stopped this turn: HTTP 429 RESOURCE_EXHAUSTED: Too many requests.; it resets at "
    ));
    let event = recorded("[reason:QUOTA_EXHAUSTED]", "end_turn");
    assert_eq!(event["error"], QUOTA);
    assert!(event.get("resets_at").is_none());
}

#[test]
fn a_typed_refusal_yields_only_to_a_specific_other_cause() {
    let mut a = running(json!({}));
    let bare = failed(&end(&mut a, 4, "refusal")).clone();
    let unread = recorded("opaque fixture", "refusal");
    for event in [&bare, &unread] {
        assert_eq!(event["error"], QUOTA);
        assert_eq!(event["class"], "usage_limit");
        assert_eq!(event["limit"], true);
        assert!(event.get("resets_at").is_none());
    }
    let other = recorded("Error 500, Message: Broken., Status: INTERNAL", "refusal");
    assert_eq!(
        other["error"],
        "Antigravity stopped this turn: HTTP 500 INTERNAL: Broken."
    );
    assert_eq!(other["limit"], false);
    let denied = recorded("UNAUTHENTICATED (code 401): Fixture denied.", "refusal");
    assert_eq!(denied["code"], "api_error_401");
    assert_eq!(denied["class"], "permission_error");
}

#[test]
fn an_answer_cut_short_is_a_failure_whatever_the_step_says() {
    for (stop, reason) in [
        (
            "max_tokens",
            "the answer reached the model's output token limit",
        ),
        (
            "max_turn_requests",
            "the turn reached its limit of model requests",
        ),
        ("error", "error"),
    ] {
        let mut a = running(json!({}));
        say(&mut a, "partial");
        step(&mut a, 15, "");
        step(&mut a, 17, MISSING);
        let batch = end(&mut a, 4, stop);
        assert!(prompted(&batch).is_none());
        let event = failed(&batch);
        assert_eq!(event["error"], format!("Antigravity stopped: {reason}"));
        assert_eq!(event["limit"], false);
    }
}

#[test]
fn a_flood_of_lines_that_are_not_frames_ends_the_turn() {
    let mut a = running(json!({}));
    for n in 0..100 {
        assert!(a.line(&format!("noise {n}")).is_empty());
    }
    assert!(a.active());
    let batch = a.line("noise 100");
    assert_eq!(
        failed(&batch)["error"],
        "Antigravity stream failed: too many lines that are not JSON: noise 95\nnoise 96\nnoise 97\nnoise 98\nnoise 99"
    );
    assert!(batch.ends_with(&[Effect::Close, Effect::Terminate]));
}

#[test]
fn a_refused_prompt_separates_capacity_from_the_logins_quota() {
    let refuse = |message: &str| {
        let mut a = running(json!({}));
        let batch = a.receive(json!({"id":4,"error":{"code":-32603,"message":message}}));
        failed(&batch).clone()
    };
    let event = refuse("RESOURCE_EXHAUSTED (code 429): Selected model is at capacity.");
    assert_eq!(event["code"], "api_error_529");
    assert_eq!(event["capacity"], true);
    assert!(event.get("resets_at").is_none());

    let before = chrono::Utc::now().timestamp();
    let event = refuse("RESOURCE_EXHAUSTED (code 429): Slow down. retryDelay:30s");
    assert_eq!(event["code"], "api_error_429");
    assert_eq!(event["capacity"], false);
    resets_in(&event, 30, before);
}

#[test]
fn only_the_clis_own_error_line_classifies_an_exit() {
    let mut a = running(json!({}));
    assert!(
        a.line("Error: UNAUTHENTICATED (code 401): Fixture denied.")
            .is_empty()
    );
    let gone = a.exit(1, "");
    let event = failed(&gone);
    assert_eq!(event["code"], "api_error_401");
    assert_eq!(event["class"], "permission_error");
    assert_eq!(event["limit"], false);
    assert_eq!(event["exit_code"], 1);
    assert_eq!(event["process_exit"], true);
    assert_eq!(
        event["error"],
        "Process exited (exit code 1): Error: UNAUTHENTICATED (code 401): Fixture denied."
    );

    let mut a = running(json!({}));
    let gone = a.exit(1, "child: UNAUTHENTICATED (code 401): Fixture denied.");
    unclassified(failed(&gone));
    assert_eq!(failed(&gone)["limit"], false);

    // The response body is printed on the lines below the error.
    let before = chrono::Utc::now().timestamp();
    let mut a = running(json!({}));
    let gone = a.exit(
        1,
        "Error: RESOURCE_EXHAUSTED (code 429): Slow down.\n{\n  \"retryDelay\": \"3600s\"\n}",
    );
    let event = failed(&gone);
    assert_eq!(event["code"], "api_error_429");
    assert_eq!(event["limit"], true);
    resets_in(event, 3600, before);
}

#[tokio::test(start_paused = true)]
async fn a_silent_prompt_reports_its_recorded_cause() {
    for (text, error) in [
        (
            "Error 500, Message: Broken., Status: INTERNAL",
            "Antigravity stopped this turn: HTTP 500 INTERNAL: Broken.",
        ),
        // The process is going away, so a lost answer cannot be continued.
        (
            MISSING,
            "Antigravity stopped this turn: HTTP 404 NOT_FOUND: Fixture was not found.",
        ),
    ] {
        let mut a = running(json!({}));
        step(&mut a, 15, "");
        step(&mut a, 17, text);
        tokio::time::advance(Duration::from_secs(900)).await;
        let batch = a.acp_silence();
        assert_eq!(failed(&batch)["error"], error);
        assert!(prompted(&batch).is_none());
        assert!(batch.ends_with(&[Effect::Close, Effect::Terminate]));
    }
}
