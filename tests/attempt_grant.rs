//! Managed admission through the development runner and a temporary HTTP hub.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

fn paid() -> Value {
    json!({
        "id":"paid", "job_id":"job", "bot":"ops", "lane":"main",
        "conversation":{"id":"room"}, "lease_seconds":120,
        "start_reserved":true, "start_reservation_seconds":180,
        "message":{"id":"first","from_actor":"human:fixture","body":"Hello"},
        "config":{"runtime":"claude","harness":"claude","model":"fixture",
            "fallback":{"runtime":"codex","model":"alternate"}},
        "attempt_credential_required":true,
        "subscriptions":[{"source":"agent","id":"plan","runtime":"claude",
            "kind":"claude_token","revision":2}],
        "attempt_credential":{"synthetic":true,"id":"plan","runtime":"claude",
            "kind":"claude_token","revision":2}
    })
}

#[derive(Default)]
struct Hub {
    claim: Option<Value>,
    refusal: Option<&'static str>,
    offered: Option<bool>,
    starts: usize,
    claims_after_start: usize,
    completions: Vec<Value>,
    events: usize,
    leaked: bool,
    activation: bool,
}

type Shared = Arc<Mutex<Hub>>;

async fn post_to_hub(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut hub = shared.lock().unwrap();
    let serialized = body.to_string();
    hub.leaked |= [
        "attempt_credential\"",
        "claude_token",
        "discard-this-marker",
    ]
    .iter()
    .any(|label| serialized.contains(*label));
    let reply = match path.as_str() {
        "runners/heartbeat" => {
            hub.offered = Some(
                body["capabilities"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|v| v == "attempt_credentials_v1")),
            );
            let mut response = json!({"turns_at_once":1});
            if hub.refusal == Some("burst_draining") {
                response["burst_lease"] =
                    json!({"confirmed_at_ms":1,"run_seconds":180,"draining":false});
            }
            response
        }
        "jobs/claim" => {
            if hub.starts > 0 {
                hub.claims_after_start += 1;
            }
            json!({"attempt":hub.claim.take()})
        }
        "attempts/paid/start-place" => json!({"reserved":true}),
        "attempts/paid/started" => {
            hub.starts += 1;
            assert!(body["thread_id"].is_string());
            assert!(headers["idempotency-key"] == "started:paid");
            if let Some(code) = hub.refusal {
                return (StatusCode::CONFLICT, Json(json!({"error":{"code":code}})))
                    .into_response();
            }
            json!({"started":true})
        }
        "attempts/paid/inputs" => json!({"messages":[]}),
        "attempts/paid/renew" => json!({"lease_seconds":120}),
        "attempts/paid/events" => {
            let rows = body["events"].as_array().unwrap();
            hub.events += rows.len();
            json!({"ack_seq":rows.last().unwrap()["seq"]})
        }
        "attempts/paid/complete" => {
            hub.completions.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    };
    Json(reply).into_response()
}

async fn run(claim: Value, enabled: bool, refusal: Option<&'static str>) -> Result<Hub> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1,
        "integrations":{"attempt_grants":enabled,"accounts":{"subscriptions":[
            {"id":"plan","runtime":"claude","revision":2,"active":true,"capacity":1}
        ]}}})
        .to_string(),
    )?;
    let shared = Arc::new(Mutex::new(Hub {
        claim: Some(claim),
        refusal,
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(post_to_hub))
        .route(
            "/api/v2/credential-runtime",
            get(|State(shared): State<Shared>| async move {
                shared.lock().unwrap().activation = true;
                Json(json!({}))
            }),
        )
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // Reopen the same journal after a payer return. A crash marker left
    // pending would cause recovery to send a completion on this second run.
    for _ in 0..=usize::from(refusal == Some("payer_wait")) {
        let output = timeout(
            Duration::from_secs(20),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(root.path())
                .kill_on_drop(true)
                .arg("--config")
                .arg(&config)
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        ensure!(output.status.success(), "managed runner failed");
    }
    server.abort();
    let hub = std::mem::take(&mut *shared.lock().unwrap());
    assert!(hub.claim.is_none());
    assert_eq!(hub.offered, Some(enabled));
    assert!(!hub.leaked && !hub.activation);
    Ok(hub)
}

#[tokio::test]
async fn paid_admission_runs_only_the_bound_provider() -> Result<()> {
    let accepted = run(paid(), true, None).await?;
    assert_eq!(accepted.starts, 1);
    assert_eq!(accepted.completions.len(), 1);
    assert!(accepted.completions[0]["outcome"] == "completed");
    assert!(accepted.completions[0]["text"] == "Synthetic reply");

    let mut limited = paid();
    limited["config"]["synthetic_case"] = json!("limit");
    let failed = run(limited, true, None).await?;
    assert_eq!(failed.starts, 1);
    assert_eq!(failed.completions.len(), 1);
    assert!(failed.completions[0]["outcome"] == "failed");
    assert!(failed.completions[0].get("fallback").is_none());
    Ok(())
}

#[tokio::test]
async fn missing_mismatched_stale_or_disabled_grants_never_start() -> Result<()> {
    let mut missing = paid();
    missing
        .as_object_mut()
        .unwrap()
        .remove("attempt_credential");
    let mut mismatch = paid();
    mismatch["attempt_credential"]["id"] = json!("other");
    let mut extra = paid();
    extra["attempt_credential"]["value"] = json!("discard-this-marker");
    let mut stale = paid();
    stale["subscriptions"][0]["revision"] = json!(1);
    stale["attempt_credential"]["revision"] = json!(1);
    for (claim, enabled) in [
        (missing, true),
        (mismatch, true),
        (extra, true),
        (stale, true),
        (paid(), false),
    ] {
        let hub = run(claim, enabled, None).await?;
        assert_eq!(hub.starts, 0);
        assert_eq!(hub.completions.len(), 1);
        assert!(hub.completions[0]["outcome"] == "interrupted");
    }
    Ok(())
}

#[tokio::test]
async fn payer_wait_retires_the_claim_even_across_restart() -> Result<()> {
    let hub = run(paid(), true, Some("payer_wait")).await?;
    assert_eq!(hub.starts, 1);
    assert_eq!(hub.events, 0);
    assert!(hub.completions.is_empty());
    Ok(())
}

#[tokio::test]
async fn burst_refusal_yields_the_unstarted_turn_and_closes_claims() -> Result<()> {
    let hub = run(paid(), true, Some("burst_draining")).await?;
    assert_eq!(hub.starts, 1);
    assert_eq!(hub.claims_after_start, 0);
    assert_eq!(hub.completions.len(), 1);
    assert!(hub.completions[0]["outcome"] == "interrupted");
    assert!(hub.completions[0]["yielded"] == true);
    Ok(())
}
