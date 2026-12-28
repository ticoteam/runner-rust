//! Change the desired response after the fallback has spoken. Wait for the
//! following heartbeat before releasing the provider or retrying completion.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, sync::Notify, time::timeout};

#[derive(Default)]
struct Record {
    step: usize,
    seen: usize,
    beat: usize,
    claimed: bool,
    opened: usize,
    rows: usize,
    receipts: Vec<String>,
    results: Vec<(String, Bytes)>,
}
struct Hub {
    initial: bool,
    change: Option<bool>,
    record: Mutex<Record>,
    hint: Notify,
    pulse: Notify,
    partial: Notify,
    pending: Notify,
    retry: Notify,
}
type Shared = Arc<Hub>;

fn refused() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":{"code":"busy","detail":"fixture busy"}})),
    )
        .into_response()
}

async fn desired(State(hub): State<Shared>) -> Response {
    let mut r = hub.record.lock().unwrap();
    r.seen = r.step;
    let enabled = match r.step {
        0 => hub.initial,
        1 => match hub.change {
            Some(next) => next,
            None => return refused(),
        },
        _ => !hub.change.unwrap_or(hub.initial),
    };
    Json(
        json!({"features":{"run_failure":enabled,"limit_resets_at":enabled,
        "source_continue":enabled,"attempt_thread":true,"capacity_continue":enabled}}),
    )
    .into_response()
}

async fn hints(State(hub): State<Shared>) -> Response {
    let frames = futures_util::stream::unfold(hub, |hub| async move {
        hub.hint.notified().await;
        let frame = "event: runner\ndata: {\"kind\":\"performance\"}\n\n";
        Some((Ok::<_, Infallible>(frame), hub))
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(frames),
    )
        .into_response()
}

async fn post_to_hub(
    State(hub): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let key = headers["idempotency-key"].to_str().unwrap();
    if path == "attempts/live/complete" {
        let first = {
            let mut r = hub.record.lock().unwrap();
            r.results.push((key.to_owned(), bytes));
            r.results.len() == 1
        };
        if first {
            hub.pending.notify_one();
            hub.retry.notified().await;
            return refused();
        }
        return Json(json!({"accepted":true})).into_response();
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let mut r = hub.record.lock().unwrap();
    let reply = match path.as_str() {
        "runners/heartbeat" => {
            r.beat = r.seen;
            hub.pulse.notify_one();
            json!({"turns_at_once":1})
        }
        "jobs/claim" if !r.claimed => {
            r.claimed = true;
            json!({"attempt":{"id":"live","lane":"main","bot":"ops","job_id":"job",
                "message":{"id":"message","body":"reply","from_actor":"human:fixture"},
                "conversation":{"id":"room"},"session_epoch":2,"lease_seconds":60,
                "config":{"runtime":"codex","model":"primary","synthetic_case":"limit",
                    "fallback":{"harness":"antigravity","model":"side","synthetic_case":"acp-held-limit"}}}})
        }
        "attempts/live/started" => {
            r.opened += 1;
            json!({"started":true})
        }
        "attempts/live/thread" => {
            r.receipts.push(key.to_owned());
            json!({"accepted":true})
        }
        "attempts/live/renew" => json!({"lease_seconds":60}),
        "attempts/live/inputs" => json!({"messages":[]}),
        "attempts/live/events" => {
            for row in body["events"].as_array().unwrap() {
                r.rows += 1;
                assert_eq!(row["seq"], r.rows);
                if row["kind"] == "delta" && row["payload"]["text"] == "Synthetic partial" {
                    hub.partial.notify_one();
                }
            }
            json!({"ack_seq":r.rows})
        }
        _ => json!({}),
    };
    Json(reply).into_response()
}

async fn advance(hub: &Hub, step: usize) -> Result<()> {
    hub.record.lock().unwrap().step = step;
    hub.hint.notify_one();
    timeout(Duration::from_secs(5), async {
        while hub.record.lock().unwrap().beat != step {
            hub.pulse.notified().await;
        }
    })
    .await?;
    Ok(())
}

async fn check(initial: bool, change: Option<bool>) -> Result<()> {
    let root = tempfile::tempdir()?;
    let hub = Arc::new(Hub {
        initial,
        change,
        record: Mutex::default(),
        hint: Notify::new(),
        pulse: Notify::new(),
        partial: Notify::new(),
        pending: Notify::new(),
        retry: Notify::new(),
    });
    let router = Router::new()
        .route("/api/v2/{*path}", post(post_to_hub))
        .route("/api/v2/runners/desired", get(desired))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(hints))
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"url":url,"synthetic":true,"capacity":1}).to_string(),
    )?;
    let mut runner = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .arg("--config")
        .arg(&config)
        .args(["run", "--once"])
        .kill_on_drop(true)
        .spawn()?;
    timeout(Duration::from_secs(10), hub.partial.notified()).await?;
    advance(&hub, 1).await?;
    assert!(hub.record.lock().unwrap().results.is_empty());
    let before = chrono::Utc::now().timestamp();
    for dir in fs::read_dir(root.path().join("runner-state/work"))? {
        let dir = dir?;
        ensure!(dir.file_type()?.is_dir());
        fs::write(dir.path().join(".finish-synthetic-turn"), b"")?;
    }
    timeout(Duration::from_secs(8), hub.pending.notified()).await?;
    advance(&hub, 2).await?;
    hub.retry.notify_one();
    let status = timeout(Duration::from_secs(12), runner.wait()).await??;
    server.abort();
    ensure!(status.success());
    let r = hub.record.lock().unwrap();
    assert_eq!(r.opened, 1);
    // The source fence is a pre-prompt decision. A later change cannot undo it.
    let source = r
        .receipts
        .iter()
        .filter(|k| k.starts_with("source-"))
        .count();
    assert_eq!(source, if initial { 2 } else { 0 });
    assert_eq!(r.results.len(), 2);
    assert_eq!(r.results[0].0, "complete:live");
    assert!(
        r.results[0] == r.results[1],
        "completion key or bytes changed"
    );
    let result: Value = serde_json::from_slice(&r.results[0].1)?;
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["limited"], true);
    assert_eq!(result["fallback"], "antigravity");
    assert_eq!(result["last_seq"], r.rows);
    let enabled = change.unwrap_or(initial);
    for key in ["limit_resets_at", "failure", "source_continuation"] {
        assert_eq!(result.get(key).is_some(), enabled, "{key}");
    }
    if enabled {
        assert_eq!(
            result["failure"],
            json!({"kind":"usage_limit","code":"api_error_429","retryable":true,"capacity":false})
        );
        assert_eq!(result["source_continuation"]["runtime"], "antigravity");
        let stamp =
            chrono::DateTime::parse_from_rfc3339(result["limit_resets_at"].as_str().unwrap())?;
        assert!((before + 30..=chrono::Utc::now().timestamp() + 31).contains(&stamp.timestamp()));
    }
    Ok(())
}

#[tokio::test]
async fn a_rollback_during_output_removes_new_completion_fields() -> Result<()> {
    check(true, Some(false)).await
}

#[tokio::test]
async fn support_arriving_during_output_is_used_by_completion() -> Result<()> {
    check(false, Some(true)).await
}

#[tokio::test]
async fn a_transient_desired_failure_preserves_the_accepted_fields() -> Result<()> {
    check(true, None).await
}
