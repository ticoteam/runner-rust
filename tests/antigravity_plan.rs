//! Drive the supervisor, login queue and ACP children through a loopback hub.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use runner_rust::{
    accounts::{Accounts, antigravity},
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Seen {
    sent: Vec<Value>,
    beat: Value,
    slots: Vec<String>,
    thread: Value,
    result: Value,
    assignment: Option<Value>,
    scratch: PathBuf,
}

type Shared = Arc<Mutex<Seen>>;

async fn receive(
    State(state): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut seen = state.lock().unwrap();
    Json(match path.split('/').collect::<Vec<_>>().as_slice() {
        ["runner-logins", "connect", op] => {
            let key = headers["idempotency-key"].to_str().unwrap();
            seen.sent.push(json!([op, key, body]));
            json!({"state":"done"})
        }
        ["runners", "heartbeat"] => {
            seen.beat = body;
            json!({"turns_at_once":1})
        }
        ["jobs", "claim"] => {
            // Only release this plan after its Connect finished.
            if seen
                .sent
                .last()
                .is_some_and(|row| row[2]["state"] == "done")
            {
                json!({"attempt":seen.assignment.take()})
            } else {
                json!({"attempt":null})
            }
        }
        ["attempts", _, "started"] => {
            seen.thread = body["thread_id"].clone();
            for item in fs::read_dir(&seen.scratch).unwrap() {
                let plan = item.unwrap().path().join("plan");
                for file in fs::read_dir(plan).unwrap() {
                    let file = file.unwrap();
                    assert!(file.file_type().unwrap().is_file());
                    assert_eq!(file.metadata().unwrap().len(), 0);
                    seen.slots.push(file.file_name().into_string().unwrap());
                }
            }
            seen.slots.sort();
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        ["attempts", _, "complete"] => {
            seen.result = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

async fn run(scenario: &str, slot: &str, extra: Value) -> Result<Seen> {
    let dir = tempfile::tempdir()?;
    let scratch = dir.path().join("runner-state/turn-spaces");
    let state = Arc::new(Mutex::new(Seen {
        scratch: scratch.clone(),
        assignment: Some(json!({
            "id":"work","job_id":"job","bot":"ops","lane":"main",
            "conversation":{"id":"room"},
            "message":{"id":"hello","body":"fixture","from_actor":"human:test"},
            "config":{"runtime":"antigravity","model":"gemini-4-neon",
                "synthetic_case":format!("verify-plan-{slot}"),"auth_method":"wrong"},
            "subscriptions":[{"runtime":"antigravity","id":"one","revision":3}]
        })),
        ..Seen::default()
    }));
    let mut login = json!({"id":"connect","runtime":"antigravity","kind":"connect",
        "subscription_kind":"antigravity_login","antigravity_fixture":scenario});
    login
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let app = Router::new()
        .route("/api/v2/{*path}", post(receive))
        .route(
            "/api/v2/runner-logins",
            get(move || {
                let row = login.clone();
                async move { Json(json!({"logins":[row]})) }
            }),
        )
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_session":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let path = dir.path().join("runner.json");
    let config = json!({"synthetic":true,"url":url,"capacity":1,
        "integrations":{"fast_capacity_fixture":true,"profile_logins":true,
            "antigravity_plan":true,"accounts":{"signed_out":["antigravity"],
            "subscriptions":[{"runtime":"antigravity","id":"one","revision":3,
                "active":true,"antigravity_slot":slot}]}}});
    state::write(&path, &config)?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(20),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(dir.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(&path)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    ensure!(result??.status.success(), "managed fixture failed");
    assert_eq!(state::read::<Value>(&path)?, config);
    if scratch.exists() {
        assert_eq!(fs::read_dir(&scratch)?.count(), 0);
    }
    let seen = std::mem::take(&mut *state.lock().unwrap());
    let capabilities = seen.beat["capabilities"].as_array().unwrap();
    for name in ["antigravity_plan_v1", "antigravity_acp_v1"] {
        assert!(capabilities.contains(&json!(name)));
    }
    assert_eq!(
        seen.beat["readiness"]["runtimes"]["antigravity"]["authenticated"],
        "missing"
    );
    Ok(seen)
}

#[tokio::test]
async fn managed_connect_and_turn_use_separate_plan_homes() -> Result<()> {
    for (scenario, slot, markers) in [
        ("unified", "unified", vec!["selected", "unified"]),
        ("unsupported_before_link", "legacy", vec!["legacy"]),
    ] {
        let seen = run(scenario, slot, json!({})).await?;
        assert_eq!(seen.sent.len(), 2);
        assert_eq!(
            seen.sent[0],
            json!(["subscription","connect:connect",{"value":"synthetic"}])
        );
        assert_eq!(seen.sent[1][0], "report");
        assert_eq!(seen.sent[1][2]["state"], "done");
        assert!(seen.assignment.is_none() && seen.thread.is_string());
        assert_eq!(seen.slots, markers);
        assert_eq!(seen.result["outcome"], "completed");
        assert_eq!(seen.result["text"], "Synthetic reply");
    }
    Ok(())
}

#[tokio::test]
async fn invalid_checks_never_publish_or_release_a_plan() -> Result<()> {
    for (scenario, extra) in [
        ("unsupported_after_link", json!({})),
        ("refused", json!({})),
        ("wrong_id", json!({})),
        ("empty_models", json!({})),
        ("missing_slot", json!({})),
        ("unknown", json!({})),
        ("unified", json!({"subscription_kind":"claude_login"})),
        ("unified", json!({"command":"fixture-no-echo"})),
    ] {
        let seen = run(scenario, "unified", extra).await?;
        assert_eq!(seen.sent.len(), 1, "{scenario}");
        assert_eq!(seen.sent[0][0], "report");
        assert_eq!(seen.sent[0][2]["state"], "failed");
        assert!(!json!(seen.sent).to_string().contains("fixture-no-echo"));
        assert!(seen.assignment.is_some() && seen.thread.is_null());
    }
    Ok(())
}

#[test]
fn local_gate_and_assignment_metadata_are_closed() -> Result<()> {
    let mut cfg: Config = serde_json::from_value(json!({
        "synthetic":true,"url":"http://127.0.0.1:1",
        "integrations":{"profile_logins":true,"antigravity_plan":true,
            "accounts":{"subscriptions":[{"id":"one","runtime":"antigravity",
                "revision":3,"active":true,"antigravity_slot":"legacy"}]}}
    }))?;
    assert!(antigravity::enabled(&cfg));
    let accounts = Accounts::new(&cfg)?;
    let hop = json!({"runtime":"antigravity"});
    let mut claim = json!({"subscriptions":[{"id":"one","runtime":"antigravity","revision":3}]});
    assert!(accounts.choose(&claim, &hop).is_ok());
    claim["subscriptions"][0]["revision"] = json!(2);
    assert!(accounts.choose(&claim, &hop).is_err());
    claim["subscriptions"][0]["revision"] = json!(3);
    claim["subscriptions"][0]["antigravity_slot"] = json!("unified");
    assert!(accounts.choose(&claim, &hop).is_err());
    for key in ["antigravity_plan", "profile_logins"] {
        cfg.integrations[key] = json!("true");
        assert!(!antigravity::enabled(&cfg));
        cfg.integrations[key] = json!(true);
    }
    cfg.integrations["accounts"]["disabled"] = json!(["antigravity"]);
    assert!(!antigravity::enabled(&cfg));
    cfg.integrations["accounts"]["subscriptions"][0]["antigravity_slot"] = json!("other");
    assert!(Accounts::new(&cfg).is_err());
    Ok(())
}
