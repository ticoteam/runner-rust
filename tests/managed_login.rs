//! A single loopback poll supplies both a plan revision and an inbox wake.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    accounts::Accounts,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

#[derive(Default)]
struct Seen {
    polls: Vec<Value>,
    rotations: Vec<Value>,
    capabilities: Value,
    inbox_claims: usize,
    rewrites: Vec<Value>,
    released: bool,
    started: bool,
    results: Vec<Value>,
}

type Shared = Arc<Mutex<Seen>>;

async fn receive(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut seen = shared.lock().unwrap();
    Json(match path.as_str() {
        "runner-claude-logins" => {
            seen.polls.push(body);
            json!({"inbox_rewrites":true,"refreshes":[{"synthetic":true,
                "provider":"claude","subscription":"p","revision":1,
                "lease":"rotation","fixture":"rotated"}]})
        }
        "runner-claude-logins/p/refreshed" => {
            seen.rotations.push(body);
            json!({"stored":true,"revision":2})
        }
        "runner-inbox-rewrites/claim" => {
            seen.inbox_claims += 1;
            if seen.inbox_claims == 1 {
                json!({"job":{"id":"rewrite","model":"claude-haiku-5-5",
                    "source":"[1,2,3]","system":"Summarize","fixture":"success",
                    "subscription":{"synthetic":true,"runtime":"claude","kind":"claude_login"}}})
            } else {
                json!({"job":null})
            }
        }
        "runner-inbox-rewrites/complete" => {
            seen.rewrites.push(body);
            json!({})
        }
        "runners/heartbeat" => {
            seen.capabilities = body["capabilities"].clone();
            json!({"turns_at_once":1})
        }
        "jobs/claim" if !seen.released && !seen.rotations.is_empty() => {
            seen.released = true;
            json!({"attempt":{"id":"work","job_id":"job","bot":"demo","lane":"main",
                "conversation":{"id":"room"},
                "message":{"id":"request","body":"Hello","from_actor":"human:fixture"},
                "config":{"runtime":"claude","model":"fixture"},
                "subscriptions":[{"runtime":"claude","id":"p","revision":2}]}})
        }
        "jobs/claim" => json!({"attempt":null}),
        "attempts/work/started" => {
            seen.started = body["thread_id"].is_string();
            json!({"started":true})
        }
        "attempts/work/renew" => json!({"lease_seconds":60}),
        "attempts/work/inputs" => json!({"messages":[]}),
        "attempts/work/events" => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        "attempts/work/complete" => {
            seen.results.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

async fn exercise(flag: Value) -> Result<Seen> {
    let enabled = flag == true;
    let shared = Shared::default();
    let app = Router::new()
        .route("/api/v2/{*path}", post(receive))
        .route(
            "/api/v2/runner-logins",
            get(|| async { Json(json!({"logins":[]})) }),
        )
        .route(
            "/api/v2/runner-subscription-refreshes",
            get(|| async { Json(json!({"refreshes":[]})) }),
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
        .with_state(shared.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("runner.json");
    let config = json!({"url":format!("http://{}",listener.local_addr()?),
        "synthetic":true,"capacity":1,"integrations":{"profile_logins":true,
            "inbox_rewrites":true,"claude_login":flag,"fast_capacity_fixture":true,
            "accounts":{"signed_out":["claude"],"subscriptions":[
                {"id":"p","runtime":"claude","active":true,"revision":1}]}}});
    state::write(&path, &config)?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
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
    ensure!(output??.status.success(), "managed login fixture failed");
    assert_eq!(state::read::<Value>(&path)?, config);
    let accounts = Accounts::open(&Config::open(&path)?)?;
    let rows = accounts.subscription_report(0);
    assert_eq!(rows[0]["revision"], if enabled { 2 } else { 1 });
    assert_eq!(rows[0]["busy"], 0);
    let seen = std::mem::take(&mut *shared.lock().unwrap());
    assert_eq!(seen.polls, [json!({"live":[]})]);
    assert_eq!(seen.inbox_claims, 2);
    assert_eq!(seen.rewrites.len(), 1);
    assert_eq!(seen.rewrites[0]["id"], "rewrite");
    let result: Value = serde_json::from_str(seen.rewrites[0]["result"].as_str().unwrap())?;
    assert_eq!(result["context"], "Claude");
    Ok(seen)
}

#[tokio::test]
async fn shared_poll_rotates_before_admission_and_wakes_inbox_once() -> Result<()> {
    let seen = exercise(json!(true)).await?;
    let capabilities = seen.capabilities.as_array().unwrap();
    assert!(capabilities.windows(3).any(|names| {
        names[0] == "model_connect_v1"
            && names[1] == "claude_login_v1"
            && names[2] == "turns_at_once_v1"
    }));
    assert_eq!(
        seen.rotations,
        [json!({"lease":"rotation","revision":1,"state":"succeeded","synthetic":true})]
    );
    assert!(seen.released && seen.started);
    assert_eq!(seen.results.len(), 1);
    assert_eq!(seen.results[0]["outcome"], "completed");
    assert_eq!(seen.results[0]["text"], "Synthetic reply");
    Ok(())
}

#[tokio::test]
async fn inbox_alone_ignores_rotations_without_boolean_opt_in() -> Result<()> {
    let seen = exercise(json!("true")).await?;
    let capabilities = seen.capabilities.as_array().unwrap();
    assert!(capabilities.contains(&json!("inbox_rewrites_v1")));
    assert!(!capabilities.contains(&json!("claude_login_v1")));
    assert!(seen.rotations.is_empty());
    assert!(!seen.released && !seen.started && seen.results.is_empty());
    Ok(())
}
