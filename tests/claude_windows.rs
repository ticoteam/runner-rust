//! Synthetic Claude quota frames through the public adapter. The account cases
//! feed the resulting events to an in-memory login, as a finished turn would.
use runner_rust::{
    accounts::{Accounts, Lease},
    providers::{Adapter, Effect},
    state::Config,
};
use serde_json::{Value, json};

const FIVE_HOUR: i64 = 1_792_120_200;
const WEEK: i64 = 1_792_440_000;
const FIVE_HOUR_AT: &str = "2026-10-16T03:10:00+00:00";
const WEEK_AT: &str = "2026-10-19T20:00:00+00:00";
const NOTICE: &str = "You've hit your session limit · resets 12:40am (UTC)";

fn events(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Event(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn turn() -> Adapter {
    let mut adapter = Adapter::new("claude", json!({})).unwrap();
    adapter.begin("synthetic");
    adapter
}

fn limits(info: &Value) -> Value {
    json!({"type":"rate_limit_event","rate_limit_info":info})
}

/// Every event a quota frame yields, without the turn's generated identity.
fn windows(info: Value) -> Vec<Value> {
    events(turn().receive(limits(&info)))
        .into_iter()
        .map(|mut event| {
            let row = event.as_object_mut().unwrap();
            assert_eq!(row.remove("kind").unwrap(), "rate_limits");
            assert!(row.remove("turn_id").unwrap().is_string());
            row.remove("thread_id").unwrap();
            event
        })
        .collect()
}

fn failed(effects: Vec<Effect>) -> Value {
    events(effects)
        .into_iter()
        .find(|event| event["kind"] == "turn_failed")
        .expect("the turn must fail")
}

fn notice(error: &str, model: &str, text: &str) -> Value {
    let mut frame = json!({"type":"assistant","message":{"id":"m","model":model,
        "content":[{"type":"text","text":text}]}});
    if !error.is_empty() {
        frame["error"] = json!(error);
    }
    frame
}

fn login() -> (Accounts, Lease) {
    let config: Config = serde_json::from_value(json!({
        "synthetic":true,"url":"http://127.0.0.1:11111","integrations":{"accounts":{}}
    }))
    .unwrap();
    let accounts = Accounts::new(&config).unwrap();
    let lease = accounts
        .choose_at(&json!({}), &json!({"runtime":"claude"}), 1)
        .unwrap();
    (accounts, lease)
}

#[test]
fn both_plan_windows_report_their_own_share_reset_and_status() {
    let rows = windows(json!({"status":"allowed","rateLimitType":"five_hour",
        "resetsAt":FIVE_HOUR,"overageStatus":"rejected","isUsingOverage":false,
        "unifiedWindows":{"seven_day":{"utilization":0.17,"resetsAt":WEEK},
            "five_hour":{"utilization":0.53,"resetsAt":FIVE_HOUR}}}));
    assert_eq!(
        rows,
        [
            json!({"used_percent":53.0,"window_minutes":300,"resets_at":FIVE_HOUR_AT,"status":"allowed"}),
            json!({"used_percent":17.0,"window_minutes":10080,"resets_at":WEEK_AT,"status":null}),
        ]
    );
    // A window's own status wins over the event's.
    let rows = windows(
        json!({"status":"rejected","rateLimitType":"seven_day","unifiedWindows":{
        "five_hour":{"utilization":0,"status":"allowed"},
        "seven_day":{"utilization":1,"status":"allowed_warning"}}}),
    );
    assert_eq!(rows[0]["used_percent"], 0.0);
    assert_eq!(rows[0]["status"], "allowed");
    assert_eq!(rows[1]["used_percent"], 100.0);
    assert_eq!(rows[1]["status"], "allowed_warning");
}

#[test]
fn unreadable_shares_are_unknown_and_unlisted_windows_are_left_out() {
    let rows = windows(
        json!({"status":"allowed","rateLimitType":"seven_day","resetsAt":WEEK,
        "unifiedWindows":{"five_hour":{"utilization":1.5,"resetsAt":FIVE_HOUR},
            "seven_day":{"utilization":"0.2"},"seven_day_opus":{"utilization":0.9},
            "monthly":{"utilization":0.1}}}),
    );
    assert_eq!(
        rows,
        [
            json!({"used_percent":null,"window_minutes":300,"resets_at":FIVE_HOUR_AT,"status":null}),
            json!({"used_percent":null,"window_minutes":10080,"resets_at":WEEK_AT,"status":"allowed"}),
        ]
    );
    for bad in [
        json!(-0.01),
        json!(1.01),
        json!("0.4"),
        json!(f64::MAX),
        Value::Null,
    ] {
        for info in [
            json!({"unifiedWindows":{"five_hour":{"utilization":bad}}}),
            json!({"rateLimitType":"five_hour","utilization":bad}),
        ] {
            assert_eq!(windows(info)[0]["used_percent"], Value::Null, "{bad}");
        }
    }
    // An older CLI names one window and gives no share.
    assert_eq!(
        windows(
            json!({"status":"allowed_warning","rateLimitType":"five_hour","resetsAt":FIVE_HOUR})
        ),
        [
            json!({"used_percent":null,"window_minutes":300,"resets_at":FIVE_HOUR_AT,"status":"allowed_warning"})
        ]
    );
    for missing in [Value::Null, json!("rejected"), json!([])] {
        assert!(windows(missing).is_empty());
    }
}

#[test]
fn outer_fields_fill_only_gaps_in_the_named_window() {
    let week =
        json!({"status":"allowed","rateLimitType":"seven_day","utilization":0.42,"resetsAt":WEEK});
    assert_eq!(
        windows(week.clone()),
        [
            json!({"used_percent":42.0,"window_minutes":10080,"resets_at":WEEK_AT,"status":"allowed"})
        ]
    );
    let rows = windows(
        json!({"rateLimitType":"five_hour","utilization":0.6,"resetsAt":FIVE_HOUR,
        "unifiedWindows":{"five_hour":{"utilization":0.53},"seven_day":{"utilization":null,"resetsAt":null}}}),
    );
    assert_eq!(rows[0]["used_percent"], 53.0);
    assert_eq!(rows[0]["resets_at"], FIVE_HOUR_AT);
    assert_eq!(rows[1]["used_percent"], Value::Null);
    assert_eq!(rows[1]["resets_at"], Value::Null);
    // An unusable inner share does not hide a valid outer one.
    for bad in [json!("x"), json!(7)] {
        let rows = windows(json!({"rateLimitType":"five_hour","utilization":0.905,
            "resetsAt":"1792120200.75","unifiedWindows":{"five_hour":{"utilization":bad,"resetsAt":null}}}));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["used_percent"], 90.5);
        assert_eq!(rows[0]["resets_at"], FIVE_HOUR_AT);
    }
    // A named window missing from the unified set still gets its own row.
    let mut partial = week;
    partial["unifiedWindows"] = json!({"five_hour":{"utilization":0.1}});
    let rows = windows(partial);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["used_percent"], 10.0);
    assert_eq!(rows[1]["used_percent"], 42.0);
}

#[test]
fn a_model_week_is_marked_and_an_unknown_window_stays_unknown() {
    assert_eq!(
        windows(
            json!({"status":"allowed_warning","rateLimitType":"seven_day_overage_included",
            "utilization":0.85,"resetsAt":WEEK})
        ),
        [
            json!({"used_percent":85.0,"window_minutes":null,"resets_at":WEEK_AT,
            "status":"allowed_warning","scope":"model"})
        ]
    );
    let other = windows(json!({"rateLimitType":"monthly","utilization":0.5}));
    assert_eq!(
        other,
        [json!({"used_percent":null,"window_minutes":null,"resets_at":null,"status":null})]
    );
}

#[test]
fn a_model_week_never_replaces_or_holds_the_plan_week() {
    let (accounts, lease) = login();
    let now = FIVE_HOUR - 3600;
    let plan =
        json!({"status":"allowed","rateLimitType":"seven_day","utilization":0.42,"resetsAt":WEEK});
    let model = json!({"status":"rejected","rateLimitType":"seven_day_overage_included",
        "utilization":1.0,"resetsAt":WEEK});
    let mut adapter = turn();
    for info in [plan, model] {
        for event in events(adapter.receive(limits(&info))) {
            lease.try_record_at(&event, now).unwrap();
        }
    }
    let report = &accounts.readiness_at(now)["claude"];
    assert_eq!(report["weekly"]["used_percent"], 42.0);
    assert_eq!(report["model_weekly"]["used_percent"], 100.0);
    assert!(report["five_hour"].is_null());
    // The spent model names no reset for the login, so the short default applies.
    lease
        .try_record_at(&json!({"kind":"turn_failed","limit":true}), now)
        .unwrap();
    let report = &accounts.readiness_at(now)["claude"];
    assert_eq!(report["limited_until"], now + 1800);
}

#[test]
fn an_almost_full_window_does_not_extend_the_hold_past_the_spent_one() {
    let (accounts, lease) = login();
    let now = 1_792_000_000;
    let (soon, later) = (now + 3600, now + 4 * 3600);
    let info = json!({"status":"rejected","rateLimitType":"seven_day","utilization":1.0,"resetsAt":soon,
        "unifiedWindows":{"five_hour":{"utilization":0.99996,"resetsAt":later,"status":"allowed"},
            "seven_day":{"utilization":1.0,"resetsAt":soon}}});
    let mut adapter = turn();
    let rows = events(adapter.receive(limits(&info)));
    assert_eq!(rows[0]["used_percent"], 99.99);
    assert_eq!(rows[1]["used_percent"], 100.0);
    for event in rows.iter().chain([&failed(adapter.exit(1, ""))]) {
        lease.try_record_at(event, now).unwrap();
    }
    assert_eq!(accounts.readiness_at(now)["claude"]["limited_until"], soon);
    let alone = windows(json!({"rateLimitType":"five_hour","utilization":0.99996}));
    assert_eq!(alone[0]["used_percent"], 99.99);
}

#[test]
fn a_window_more_than_eight_days_away_cannot_hold_a_login() {
    for (delay, held) in [(8 * 86400, 8 * 86400), (8 * 86400 + 1, 1800)] {
        let (accounts, lease) = login();
        let now = WEEK - delay;
        let mut adapter = turn();
        let info = json!({"status":"rejected","rateLimitType":"seven_day","resetsAt":WEEK});
        for event in events(adapter.receive(limits(&info)))
            .into_iter()
            .chain(events(adapter.exit(0, "")))
        {
            lease.try_record_at(&event, now).unwrap();
        }
        assert_eq!(
            accounts.readiness_at(now)["claude"]["limited_until"],
            now + held
        );
    }
}

#[test]
fn a_refused_window_holds_the_login_until_its_own_reset() {
    let (accounts, lease) = login();
    let now = FIVE_HOUR - 3000;
    let mut adapter = turn();
    let info = json!({"status":"rejected","rateLimitType":"five_hour","resetsAt":FIVE_HOUR,
        "overageStatus":"rejected","isUsingOverage":false});
    let mut rows = events(adapter.receive(limits(&info)));
    rows.extend(events(adapter.exit(0, "")));
    for event in &rows {
        lease.try_record_at(event, now).unwrap();
    }
    assert_eq!(
        accounts.readiness_at(now)["claude"]["limited_until"],
        FIVE_HOUR
    );
}

#[test]
fn only_a_refusal_extra_usage_does_not_cover_ends_the_turn() {
    for (extra, spent) in [
        (json!({}), true),
        (
            json!({"overageStatus":"rejected","isUsingOverage":false,"overageInUse":false}),
            true,
        ),
        (json!({"isUsingOverage":"true"}), true),
        (json!({"isUsingOverage":true}), false),
        (json!({"overageInUse":true}), false),
        (json!({"overageStatus":"allowed"}), false),
        (json!({"overageStatus":"allowed_warning"}), false),
        (json!({"status":"allowed_warning"}), false),
    ] {
        let mut info =
            json!({"status":"rejected","rateLimitType":"five_hour","resetsAt":FIVE_HOUR});
        info.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut adapter = turn();
        // The reading goes out either way.
        let rows = events(adapter.receive(limits(&info)));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], info["status"]);
        // A spent login takes no further input. Paid usage keeps the turn open.
        assert_eq!(adapter.steer("more").is_empty(), spent, "{extra}");
        if spent {
            let row = failed(adapter.exit(0, ""));
            assert_eq!(row["error"], "Claude usage limit reached");
            assert_eq!(row["class"], "usage_limit");
            assert_eq!(row["code"], "api_error_429");
            assert_eq!(row["limit"], true);
            assert_eq!(row["retryable"], true);
        }
    }
    let mut adapter = turn();
    adapter.receive(limits(
        &json!({"status":"rejected","rateLimitType":"five_hour","isUsingOverage":true}),
    ));
    let done =
        events(adapter.receive(json!({"type":"result","subtype":"success","result":"done"})));
    assert!(done.iter().any(|event| event["kind"] == "turn_completed"));
    assert!(done.iter().all(|event| event["kind"] != "turn_failed"));
}

#[test]
fn a_blocked_reply_reports_the_window_without_a_separate_event() {
    let info = json!({"status":"rejected","rateLimitType":"seven_day","resetsAt":4_102_444_800_i64,
        "overageStatus":"rejected","isUsingOverage":false});
    let mut frame = notice(
        "rate_limit",
        "<synthetic>",
        "API Error: Request rejected (429)",
    );
    frame["api_error"] = json!("usage_limit_reached");
    frame["api_error_params"] = json!({"rate_limit_info":info});
    let mut nested = frame.clone();
    nested["parent_tool_use_id"] = json!("child");

    let mut adapter = turn();
    assert!(events(adapter.receive(nested)).is_empty());
    let rows = events(adapter.receive(frame));
    assert_eq!(rows[0]["kind"], "rate_limits");
    assert_eq!(rows[0]["status"], "rejected");
    assert_eq!(rows[0]["window_minutes"], 10080);
    assert_eq!(rows[0]["resets_at"], "2100-01-01T00:00:00+00:00");
    assert_eq!(rows[1]["kind"], "message");
    let row = failed(adapter.exit(0, ""));
    assert_eq!(row["error"], "API Error: Request rejected (429)");
    assert_eq!(row["code"], "api_error_429");
    assert_eq!(row["limit"], true);
}

#[test]
fn only_claudes_own_words_count_as_a_limit_notice() {
    for (error, model, text, limited) in [
        ("rate_limit", "claude-synthetic", NOTICE, true),
        (
            "billing_error",
            "claude-synthetic",
            "Payment is overdue",
            true,
        ),
        ("", "<synthetic>", NOTICE, true),
        ("", "claude-synthetic", NOTICE, false),
        ("", "<synthetic>", "No response requested.", false),
    ] {
        let mut adapter = turn();
        adapter.receive(notice(error, model, text));
        assert_eq!(adapter.steer("more").is_empty(), limited, "{model} {text}");
        let row = failed(adapter.exit(1, ""));
        assert_eq!(row["limit"], limited);
        assert_eq!(row["error"] == text, limited);
    }
}

#[test]
fn a_reported_status_outranks_an_earlier_refusal() {
    let info = json!({"status":"rejected","rateLimitType":"five_hour"});
    for (status, text, class, code, limit) in [
        (None, "stopped", "usage_limit", "api_error_429", true),
        // Words alone cannot turn a proven refusal into busy capacity or a sign-in.
        (None, "Overloaded", "usage_limit", "api_error_429", true),
        (
            None,
            "Please run /login",
            "usage_limit",
            "api_error_429",
            true,
        ),
        (
            Some(500),
            "stopped",
            "provider_error",
            "api_error_500",
            true,
        ),
        (
            Some(413),
            "stopped",
            "validation_error",
            "request_too_large",
            false,
        ),
    ] {
        let mut adapter = turn();
        adapter.receive(limits(&info));
        let mut result = json!({"type":"result","is_error":true,"result":text});
        if let Some(status) = status {
            result["api_error_status"] = json!(status);
        }
        let row = failed(adapter.receive(result));
        assert_eq!(row["class"], class, "{text}");
        assert_eq!(row["code"], code, "{text}");
        assert_eq!(row["limit"], limit, "{text}");
        assert!(row.get("capacity").is_none() && row.get("auth_rejected").is_none());
    }
    // A notice marks the limit and leaves the class to the result.
    let mut adapter = turn();
    adapter.receive(notice("billing_error", "<synthetic>", "Payment is overdue"));
    let row = failed(adapter.receive(json!({"type":"result","is_error":true,"result":"stopped"})));
    assert_eq!(row["class"], "provider_error");
    assert_eq!(row["limit"], true);
    assert!(row.get("retryable").is_none());
}

#[test]
fn a_warm_turn_keeps_a_reading_sent_before_its_prompt_is_echoed() {
    let mut adapter = turn();
    adapter.receive(json!({"type":"result","subtype":"success","result":"first"}));
    assert!(!adapter.active());
    adapter.begin("second");
    let mut early =
        limits(&json!({"status":"allowed","rateLimitType":"five_hour","utilization":0.2}));
    let rows = events(adapter.receive(early.clone()));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["used_percent"], 20.0);
    early["parent_tool_use_id"] = json!("child");
    assert!(adapter.receive(early).is_empty());
    // Other output before the echo still belongs to no turn.
    let stale = json!({"type":"result","subtype":"success","result":"stale"});
    assert!(adapter.receive(stale).is_empty());
    assert!(adapter.active());
}
