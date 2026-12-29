use runner_rust::{accounts::Accounts, state::Config};
use serde_json::{Value, json};

fn registry(accounts: Value) -> Accounts {
    let config: Config = serde_json::from_value(json!({
        "synthetic":true,"url":"http://127.0.0.1:11111",
        "profiles":{"local":{"share_operator":false,"runtimes":{"claude":true}},
                    "shared-one":{"share_operator":true},"shared-two":{"share_operator":true}},
        "integrations":{"accounts":accounts}
    }))
    .unwrap();
    Accounts::new(&config).unwrap()
}

#[test]
fn legacy_and_computer_selection_are_distinct() {
    let accounts = registry(json!({"bot_profiles":{"demo":"local"}}));
    let claude = json!({"runtime":"claude"});
    let codex = json!({"runtime":"codex"});
    assert_eq!(
        accounts
            .choose(&json!({"bot":"demo"}), &claude)
            .unwrap()
            .profile,
        "local"
    );
    assert!(accounts.choose(&json!({"bot":"demo"}), &codex).is_err());
    assert!(
        accounts
            .choose(&json!({"profile":"missing"}), &claude)
            .is_err()
    );
    assert_eq!(
        accounts
            .choose(
                &json!({"bot":"demo","profile":"missing","computer_logins_v1":true}),
                &codex
            )
            .unwrap()
            .profile,
        ""
    );
    assert_eq!(
        accounts
            .choose(&json!({"bot":"demo","profile":"shared-one"}), &claude)
            .unwrap()
            .profile,
        "shared-one"
    );
}

#[test]
fn shared_quota_is_isolated_from_private_and_other_providers() {
    let accounts = registry(json!({}));
    let first = json!({"profile":"shared-one"});
    let second = json!({"profile":"shared-two"});
    let claude = json!({"runtime":"claude"});
    let lease = accounts.choose_at(&first, &claude, 100).unwrap();
    lease.record_at(
        &json!({"kind":"rate_limits","used_percent":100,"window_minutes":300,
        "resets_at":"1970-01-01T01:00:00+00:00"}),
        100,
    );
    lease.record_at(&json!({"kind":"turn_failed","limit":true}), 101);
    assert!(accounts.choose_at(&second, &claude, 3599).is_err());
    assert!(accounts.choose_at(&second, &claude, 3600).is_ok());
    assert!(
        accounts
            .choose_at(&second, &json!({"runtime":"codex"}), 102)
            .is_ok()
    );
    assert!(
        accounts
            .choose_at(&json!({"profile":"local"}), &claude, 102)
            .is_ok()
    );
    let report = accounts.readiness_at(102);
    assert_eq!(
        report["claude"]["profiles"]["shared-two"]["shared_login"],
        true
    );
    assert_eq!(report["claude"]["five_hour"]["used_percent"], 100);
    assert!(accounts.readiness_at(3600)["claude"]["five_hour"].is_null());
}

#[test]
fn sources_have_precedence_and_rejections_expire_per_bot() {
    let accounts = registry(json!({
        "sources":{"codex":{"terminal":true,"computer":true,"shared":true},"claude":{"shared":true,"terminal":true},
            "pi":{"shared":true,"key_off":true}},
        "signed_out":["antigravity"],"bot_keys":{"one":["pi"],"two":["pi"]}
    }));
    let report = accounts.readiness();
    assert_eq!(report["codex"]["key_source"], "computer");
    assert_eq!(report["claude"]["key_source"], "terminal");
    assert_eq!(report["pi"]["authenticated"], "missing");
    assert_eq!(report["antigravity"]["authenticated"], "missing");
    let hop = json!({"runtime":"pi"});
    let one = json!({"bot":"one"});
    let lease = accounts.choose_at(&one, &hop, 100).unwrap();
    lease.record_at(&json!({"kind":"turn_failed","auth_rejected":true}), 100);
    assert!(accounts.choose_at(&one, &hop, 399).is_err());
    assert!(accounts.choose_at(&one, &hop, 400).is_ok());
    assert!(accounts.choose_at(&json!({"bot":"two"}), &hop, 120).is_ok());
    assert!(
        accounts
            .choose_at(&json!({"bot":"other"}), &hop, 120)
            .is_err()
    );
}

#[test]
fn observation_cannot_outlive_its_subscription_revision() {
    let accounts = registry(
        json!({"subscriptions":[{"id":"plan-a","revision":7,"runtime":"codex","active":true,"capacity":1}]}),
    );
    let mut attempt =
        json!({"subscriptions":[{"id":"plan-a","revision":7,"runtime":"codex","activate":true}]});
    let hop = json!({"runtime":"codex"});
    let old = accounts.choose(&attempt, &hop).unwrap();
    assert!(accounts.choose(&attempt, &hop).is_err());
    old.record(&json!({"kind":"tokens","usage":{"input":80,"cached":60,"cache_write":8,"cache_write_1h":3,"output":11}}));
    assert_eq!(accounts.subscription_report(0)[0]["usage"]["cached"], 60);
    accounts.refresh("codex", "plan-a", 8, true).unwrap();
    assert!(!old.current());
    assert!(accounts.refresh("codex", "plan-a", 7, true).is_err());
    assert!(accounts.choose(&attempt, &hop).is_err());
    attempt["subscriptions"][0]["revision"] = json!(8);
    let current = accounts.choose(&attempt, &hop).unwrap();
    old.record(&json!({"kind":"turn_failed","limit":true}));
    drop(old);
    assert!(accounts.choose(&attempt, &hop).is_err());
    assert_eq!(accounts.subscription_report(0)[0]["usage"]["cached"], 0);
    drop(current);
    assert!(accounts.choose(&attempt, &hop).is_ok());
    attempt["subscriptions"][0]["value"] = json!("synthetic-placeholder");
    assert!(accounts.choose(&attempt, &hop).is_err());
}

#[test]
fn account_projection_filters_private_fields_and_invalid_windows() {
    let accounts = registry(json!({}));
    let lease = accounts
        .choose(&json!({}), &json!({"runtime":"claude"}))
        .unwrap();
    lease.identity(
        &json!({"loggedIn":true,"email":"demo@example.test","subscriptionType":"pro",
        "untrusted":"should-never-travel","orgName":"should-never-travel"}),
    );
    lease.record(&json!({"kind":"rate_limits","window_minutes":10080,"used_percent":101}));
    let report = accounts.readiness();
    assert_eq!(report["claude"]["account"]["plan"], "pro");
    assert!(!report.to_string().contains("should-never-travel"));
    assert!(report["claude"]["weekly"].is_null());
    lease.record(&json!({"kind":"rate_limits","window_minutes":10080,"used_percent":17}));
    assert_eq!(accounts.readiness()["claude"]["weekly"]["used_percent"], 17);
    lease.identity(&json!({"loggedIn":true,"email":"next@example.test","subscriptionType":"max"}));
    assert!(accounts.readiness()["claude"]["weekly"].is_null());
}

#[test]
fn model_catalogs_are_complete_scoped_and_bounded() {
    let accounts = registry(json!({}));
    let lease = accounts
        .choose(&json!({}), &json!({"runtime":"codex"}))
        .unwrap();
    lease
        .list_models(&json!([
        {"data":[{"id":"a","supportedReasoningEfforts":[{"reasoningEffort":"low"}]},
            {"id":"hidden","hidden":true}],"nextCursor":"next"},
        {"data":[{"model":"a"},{"model":"b","displayName":"Model B"}]}]))
        .unwrap();
    assert!(
        lease
            .list_models(&json!({"data":[],"nextCursor":"lost"}))
            .is_err()
    );
    let row = &accounts.readiness()["codex"]["listed_models"];
    assert_eq!(row.as_array().unwrap().len(), 2);
    assert_eq!(row[0]["efforts"], json!(["low"]));
    assert_eq!(row[1]["display_name"], "Model B");
    let claude = accounts
        .choose(&json!({}), &json!({"runtime":"claude"}))
        .unwrap();
    claude.list_models(&json!({"models":[
        {"resolvedModel":"claude-haiku-4-5-20251001","overflow":true,"value":"default","displayName":"Default"},
        {"resolvedModel":"claude-haiku-4-5","displayName":"Haiku","supportedEffortLevels":["low","bogus","max"]}
    ]})).unwrap();
    let model = &accounts.readiness()["claude"]["listed_models"][0];
    assert_eq!(model["display_name"], "Haiku");
    assert_eq!(model["efforts"], json!(["low", "max"]));
    assert!(model.get("legacy").is_none());
    let acp = accounts
        .choose(&json!({}), &json!({"runtime":"antigravity"}))
        .unwrap();
    acp.list_models(&json!("demo-high Demo (High)\ndemo-low Demo (Low)"))
        .unwrap();
    let model = &accounts.readiness()["antigravity"]["listed_models"][0];
    assert_eq!(model["display_name"], "Demo");
    assert_eq!(model["efforts"], json!(["low", "high"]));
    assert_eq!(model["default_effort"], "high");
    let pi = accounts
        .choose(&json!({}), &json!({"runtime":"pi"}))
        .unwrap();
    let rows = (0..101)
        .map(|n| json!({"id":format!("model-{n}")}))
        .collect::<Vec<_>>();
    assert!(pi.list_models(&json!(rows)).is_err());
}
