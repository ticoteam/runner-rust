use anyhow::Result;
use axum::{
    Json, Router,
    routing::{get, post},
};
use runner_rust::{accounts::Accounts, state::Config, supervisor};
use serde_json::{Value, json};
use std::{future::pending, time::Duration};

fn fixture(options: Value) -> Value {
    json!({
        "synthetic":true, "url":"http://127.0.0.1:12345",
        "profiles":{
            "lab":{"share_operator":false,"runtimes":{"codex":true,"claude":true}},
            "offline":{"share_operator":false},
            "alias":{"share_operator":true}
        },
        "integrations":{"accounts":options}
    })
}

fn accounts(options: Value) -> Result<Accounts> {
    Accounts::new(&serde_json::from_value(fixture(options))?)
}

fn codex() -> Value {
    json!({"runtime":"codex"})
}

#[test]
fn worst_used_login_does_not_own_the_computers_windows_or_key() -> Result<()> {
    let registry = accounts(json!({"sources":{"codex":{"computer":true}}}))?;
    let own = registry.choose_at(&json!({}), &codex(), 100)?;
    let named = registry.choose_at(&json!({"profile":"lab"}), &codex(), 100)?;
    for (lease, percent) in [(&own, 17), (&named, 85)] {
        lease.try_record_at(
            &json!({"kind":"rate_limits","window_minutes":300,"used_percent":percent}),
            100,
        )?;
    }
    let rows = json!([
        {"bot":"home","config":codex()},
        {"bot":"other","profile":"offline","config":codex()},
        {"bot":"third","profile":"lab","config":codex()}
    ]);
    let doc = registry.assignment_readiness_at(&rows, false, 101)?;
    let runtime = &doc["runtimes"]["codex"];
    assert_eq!(runtime["authenticated"], "missing");
    assert_eq!(runtime["five_hour"]["used_percent"], 17);
    assert_eq!(runtime["profiles"]["lab"]["five_hour"]["used_percent"], 85);
    assert_eq!(
        runtime["key"],
        json!({"name":"OPENAI_API_KEY","source":"computer"})
    );
    assert_eq!(doc["bots"]["home"]["ready"], true);
    assert_eq!(doc["bots"]["other"]["ready"], false);
    assert_eq!(doc["bots"]["third"]["ready"], true);

    let only_lab = json!([rows[2]]);
    let doc = registry.assignment_readiness_at(&only_lab, false, 101)?;
    let runtime = &doc["runtimes"]["codex"];
    assert_eq!(runtime["authenticated"], "ready");
    assert!(runtime.get("five_hour").is_none());
    assert!(runtime.get("key").is_none());

    named.try_record_at(&json!({"kind":"turn_failed","auth_rejected":true}), 101)?;
    let doc = registry.assignment_readiness_at(&rows, false, 102)?;
    assert_eq!(doc["runtimes"]["codex"]["authenticated"], "rejected");
    assert_eq!(doc["runtimes"]["codex"]["five_hour"]["used_percent"], 17);
    assert_eq!(doc["bots"]["third"]["sign_in"], "failed");
    assert_eq!(doc["bots"]["home"]["ready"], true);
    Ok(())
}

#[test]
fn named_default_and_folder_failure_follow_the_negotiated_login() -> Result<()> {
    let mut config = fixture(json!({"bot_profiles":{"local":"offline"}}));
    config["default_profile"] = json!("lab");
    let rows = json!([
        {"bot":"local","config":codex(),"computer_logins_v1":true},
        {"bot":"absent","config":codex(),"profile":"gone","computer_logins_v1":true},
        {"bot":"assigned","config":codex(),"profile":"lab","computer_logins_v1":true}
    ]);
    let registry = Accounts::new(&serde_json::from_value(config.clone())?)?;
    let lease = registry.choose_at(&json!({}), &codex(), 100)?;
    lease.try_record_at(
        &json!({"kind":"rate_limits","window_minutes":10080,"used_percent":45}),
        100,
    )?;
    let old = registry.assignment_readiness_at(&rows, false, 101)?;
    assert_eq!(old["bots"]["local"]["profile"], "offline");
    assert_eq!(old["bots"]["absent"]["ready"], false);
    assert!(old["runtimes"]["codex"].get("weekly").is_none());
    let current = registry.assignment_readiness_at(&rows, true, 101)?;
    assert_eq!(current["runtimes"]["codex"]["weekly"]["used_percent"], 45);
    for bot in ["local", "absent", "assigned"] {
        assert_eq!(current["bots"][bot]["profile"], "lab");
        assert_eq!(current["bots"][bot]["ready"], true);
    }

    config["integrations"]["accounts"]["probes"] = json!({"lab":{"codex":"unwritable"}});
    let blocked = Accounts::new(&serde_json::from_value(config)?)?;
    let old = blocked.assignment_readiness_at(&rows, false, 101)?;
    assert!(old["bots"]["local"].get("data_problem").is_none());
    assert!(old["bots"]["absent"].get("data_problem").is_none());
    let current = blocked.assignment_readiness_at(&rows, true, 101)?;
    let runtime = &current["runtimes"]["codex"];
    assert_eq!(runtime["data_problem"], "Sessions folder is not writable");
    assert_eq!(
        current["bots"]["local"]["problems"],
        json!([runtime["data_problem"]])
    );
    assert_eq!(current["bots"]["local"]["ready"], false);
    Ok(())
}

#[test]
fn subscription_usage_survives_missing_login_and_coverage_is_per_bot() -> Result<()> {
    let registry = accounts(json!({
        "signed_out":["claude"],
        "subscriptions":[{"id":"plan","runtime":"claude","revision":1,"active":true}]
    }))?;
    let grant =
        json!({"id":"turn","subscriptions":[{"id":"plan","runtime":"claude","revision":1}]});
    let lease = registry.choose_at(&grant, &json!({"runtime":"claude"}), 100)?;
    lease.try_record_at(
        &json!({"kind":"rate_limits","window_minutes":10080,"used_percent":95}),
        100,
    )?;
    let rows = json!([
        {"bot":"covered","config":{"runtime":"claude"},"subscriptions":{"claude":"plan"}},
        {"bot":"bare","config":{"runtime":"claude"},"subscriptions":{"codex":"other"}}
    ]);
    let doc = registry.assignment_readiness_at(&rows, false, 101)?;
    let runtime = &doc["runtimes"]["claude"];
    assert_eq!(runtime["authenticated"], "missing");
    assert_eq!(runtime["weekly"]["subscription_id"], "plan");
    assert_eq!(runtime["weekly"]["attempt_id"], "turn");
    assert_eq!(doc["bots"]["bare"]["sign_in"], "missing");
    assert_eq!(doc["bots"]["bare"]["ready"], false);
    assert_eq!(doc["bots"]["covered"]["sign_in"], "ready");
    assert_eq!(doc["bots"]["covered"]["ready"], true);
    let named = json!([{"bot":"elsewhere","config":{"runtime":"claude"},"profile":"lab"}]);
    let doc = registry.assignment_readiness_at(&named, false, 101)?;
    assert_eq!(doc["runtimes"]["claude"]["weekly"]["used_percent"], 95);

    let rejected = accounts(json!({}))?;
    let lease = rejected.choose_at(&json!({}), &json!({"runtime":"claude"}), 100)?;
    lease.try_record_at(&json!({"kind":"turn_failed","auth_rejected":true}), 100)?;
    let doc = rejected.assignment_readiness_at(&rows, false, 101)?;
    assert_eq!(doc["bots"]["covered"]["ready"], true);
    assert_eq!(doc["bots"]["covered"]["sign_in"], "failed");
    assert_eq!(doc["bots"]["bare"]["ready"], false);
    Ok(())
}

#[test]
fn pi_grants_and_refusals_are_scoped_to_their_bot() -> Result<()> {
    let registry = accounts(json!({"bot_keys":{"first":["pi"],"second":["pi"]}}))?;
    let pi = json!({"runtime":"pi","model":"kimi-k3"});
    let rows = json!([
        {"bot":"first","config":pi},
        {"bot":"second","config":pi},
        {"bot":"gateway","config":{"runtime":"pi","model":"tico-medium-1.0"}}
    ]);
    let mut mixed = rows.clone();
    mixed
        .as_array_mut()
        .unwrap()
        .push(json!({"bot":"bare","config":pi}));
    let report = registry.assignment_readiness_at(&mixed, false, 100)?;
    assert_eq!(report["runtimes"]["pi"]["authenticated"], "missing");
    assert_eq!(
        report["bots"]["bare"]["problems"],
        json!(["OpenRouter API key required"])
    );
    for bot in ["first", "second", "gateway"] {
        assert_eq!(report["bots"][bot]["ready"], true);
    }
    let lease = registry.choose_at(&rows[0], &pi, 100)?;
    lease.try_record_at(&json!({"kind":"turn_failed","auth_rejected":true}), 100)?;
    let report = registry.assignment_readiness_at(&rows, false, 101)?;
    assert_eq!(report["runtimes"]["pi"]["authenticated"], "ready");
    assert_eq!(report["bots"]["first"]["sign_in"], "failed");
    assert_eq!(
        report["bots"]["first"]["problems"],
        json!(["Sign-in rejected"])
    );
    assert_eq!(report["bots"]["second"]["ready"], true);
    assert_eq!(report["bots"]["gateway"]["ready"], true);
    let report = registry.assignment_readiness_at(&rows, false, 400)?;
    assert_eq!(report["bots"]["first"]["ready"], true);
    Ok(())
}

#[test]
fn frozen_probe_uses_latest_account_only_while_ready() -> Result<()> {
    let rows = json!([{"bot":"work","config":codex(),"profile":"lab"}]);
    for probe in ["ready", "missing", "failed", "unknown", "unwritable"] {
        let registry = accounts(json!({"probes":{"lab":{"codex":probe}}}))?;
        let lease = registry.choose_at(&rows[0], &codex(), 100)?;
        for email in ["first@example.test", "second@example.test"] {
            lease.try_identity(&json!({"account":{"type":"chatgpt","email":email}}))?;
            let report = registry.assignment_readiness_at(&rows, false, 101)?;
            let runtime = &report["runtimes"]["codex"];
            for row in [runtime, &runtime["profiles"]["lab"]] {
                if probe == "ready" {
                    assert_eq!(row["account"]["email"], email);
                } else {
                    assert!(row.get("account").is_none());
                }
            }
        }
        lease.try_record_at(&json!({"kind":"turn_failed","auth_rejected":true}), 102)?;
        let report = registry.assignment_readiness_at(&rows, false, 103)?;
        let runtime = &report["runtimes"]["codex"];
        assert_eq!(runtime["authenticated"], "rejected");
        assert!(runtime.get("account").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn managed_post_separates_profiles_and_includes_distinct_guest_logins() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut settings = fixture(json!({"bot_profiles":{"helper":"lab"}}));
    settings["url"] = json!(format!("http://{}", listener.local_addr()?));
    let path = root.path().join("runner.json");
    std::fs::write(&path, serde_json::to_vec(&settings)?)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let app = Router::new()
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"burst_preparation":true}})) }),
        )
        .route(
            "/api/v2/config",
            get(|| async { Json(json!({"computer_logins_v1":true})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|uri: axum::http::Uri| async move {
                if uri.query() == Some("burst=true") {
                    Json(json!([{"bot":"guest","profile":"offline","config":codex()}]))
                } else {
                    Json(json!([
                        {"bot":"helper","computer_logins_v1":true,"config":codex()},
                        {"bot":"relationship-worker","computer_logins_v1":true,"config":codex()}
                    ]))
                }
            }),
        )
        .route(
            "/api/v2/runners/heartbeat",
            post(move |Json(beat): Json<Value>| {
                let tx = tx.clone();
                async move {
                    tx.send(beat).unwrap();
                    Json(json!({"restart":true}))
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let run = supervisor::run(Config::open(&path)?, false, pending());
    let result = tokio::time::timeout(Duration::from_secs(20), run).await;
    server.abort();
    result??;
    let beat = rx.try_recv()?;
    let report = &beat["readiness"];
    assert!(report.get("computer_profile").is_none());
    assert_eq!(report["runtimes"]["codex"]["authenticated"], "missing");
    assert!(report["runtimes"]["codex"].get("profiles").is_none());
    assert_eq!(report["bots"]["helper"]["profile"], "lab");
    assert_eq!(report["bots"]["helper"]["ready"], true);
    assert_eq!(report["bots"]["guest"]["sign_in"], "missing");
    assert_eq!(report["bots"]["relationship-worker"]["ready"], true);
    assert_eq!(
        report["bots"]["relationship-worker"]["repository_present"],
        false
    );
    assert_eq!(beat["profiles"].as_array().unwrap().len(), 3);
    Ok(())
}
