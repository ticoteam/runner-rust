//! Exercise live thread receipts with cold synthetic providers. Keep one
//! temporary store across restarts where a previous primary is required.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Exchange {
    claim: Option<Value>,
    refused: Option<String>,
    started: Value,
    receipts: Vec<(String, Value)>,
    result: Value,
    prompts: Option<usize>,
    methods: Vec<String>,
    diagnostics: Vec<String>,
    seq: usize,
}

async fn handle(
    State(state): State<Arc<Mutex<Exchange>>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut turn = state.lock().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    let reply = match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":turn.claim.take()}),
        ["attempts", _, "started"] => {
            assert!(turn.started.is_null());
            turn.started = body["thread_id"].clone();
            json!({"started":true})
        }
        ["attempts", _, "thread"] => {
            assert!(turn.started.is_string() && turn.result.is_null());
            let key = headers["idempotency-key"].to_str().unwrap();
            turn.receipts.push((key.to_owned(), body));
            if turn.refused.as_deref() == Some(key) {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({"error":{"code":"unavailable"}})),
                );
            }
            json!({"accepted":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            let events = body["events"].as_array().unwrap();
            turn.seq += events.len();
            for event in events {
                if event["kind"] == "diagnostic"
                    && let Some(message) = event["payload"]["text"].as_str()
                {
                    turn.diagnostics.push(message.to_owned());
                }
            }
            json!({"ack_seq":turn.seq})
        }
        ["attempts", _, "capture"] => {
            assert_eq!(body["truncated"], false);
            let frames = body["frames"].as_str().unwrap().lines();
            let mut prompts = 0;
            for line in frames {
                let row: Value = serde_json::from_str(line).unwrap();
                if row["dir"] == "out" {
                    if row["frame"]["type"] == "user" {
                        prompts += 1;
                    }
                    if let Some(method) = row["frame"]["method"].as_str()
                        && matches!(
                            method,
                            "thread/start"
                                | "thread/resume"
                                | "thread/compact/start"
                                | "turn/start"
                        )
                    {
                        turn.methods.push(method.to_owned());
                    }
                }
            }
            turn.prompts = Some(prompts);
            json!({})
        }
        ["attempts", _, "complete"] => {
            assert_eq!(body["last_seq"], turn.seq);
            turn.result = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    };
    (StatusCode::OK, Json(reply))
}

fn claim(id: &str, runtime: &str, case: &str) -> Value {
    json!({"id":id,"lane":"main","bot":"ops","conversation":{"id":"room"},"session_epoch":2,
        "message":{"id":id,"body":"reply","from_actor":"human:fixture"},
        "config":{"runtime":runtime,"model":"primary","synthetic_case":case,"capture_stream":"on"}})
}

async fn run(
    root: &TempDir,
    claim: Value,
    thread: bool,
    source: bool,
    refused: Option<&str>,
) -> Result<Exchange> {
    let state = Arc::new(Mutex::new(Exchange {
        claim: Some(claim),
        refused: refused.map(str::to_owned),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(handle))
        .route(
            "/api/v2/runners/desired",
            get(move || async move {
                Json(
                    json!({"features":{"run_session":true,"attempt_thread":thread,
                    "source_continue":source,"capacity_continue":true}}),
                )
            }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1,
            "integrations":{"fast_capacity_fixture":true}})
        .to_string(),
    )?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(20),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    ensure!(output??.status.success(), "runner failed");
    let turn = std::mem::take(&mut *state.lock().unwrap());
    assert!(turn.claim.is_none() && turn.started.is_string() && turn.result.is_object());
    Ok(turn)
}

#[tokio::test]
async fn replacement_reports_the_previous_primary_until_pi_confirms() -> Result<()> {
    for negotiated in [true, false] {
        let root = tempfile::tempdir()?;
        let pi = |id| claim(id, "pi", "compact-refusal");
        let first = run(&root, pi("initial"), negotiated, false, None).await?;
        assert!(first.receipts.is_empty());
        let mut retry = pi("replace");
        retry["config"]["compact_first"] = json!(true);
        let second = run(&root, retry, negotiated, false, None).await?;
        assert_eq!(second.result["session"]["why"], "compact_failed");
        assert_eq!(second.result["outcome"], "completed");
        let third = run(&root, pi("resume"), negotiated, false, None).await?;
        assert_eq!(third.result["session"]["kind"], "resumed");
        assert!(third.receipts.is_empty());
        assert_ne!(third.started, first.started);
        if negotiated {
            assert_eq!(second.started, first.started);
            assert_eq!(
                second.receipts,
                [(
                    "thread:replace".to_owned(),
                    json!({"thread_id":third.started})
                )]
            );
        } else {
            assert_eq!(second.started, third.started);
            assert!(second.receipts.is_empty());
        }
    }
    Ok(())
}

#[tokio::test]
async fn jobless_fallback_needs_both_features_and_a_reservation_before_input() -> Result<()> {
    let mut row = claim("hop", "codex", "limit");
    row["config"]["fallback"] = json!({"runtime":"claude","model":"side","effort":"high"});
    let pending = "source-pending:hop:claude";
    for (thread, source, refusal) in [
        (true, true, None),
        (true, true, Some(pending)),
        (false, true, None),
        (true, false, None),
    ] {
        let root = tempfile::tempdir()?;
        let turn = run(&root, row.clone(), thread, source, refusal).await?;
        assert!(turn.result.get("source_continuation").is_none());
        if refusal.is_some() {
            assert_eq!(turn.result["outcome"], "failed");
            assert_eq!(turn.prompts, Some(0));
            assert_eq!(turn.receipts.len(), 1);
            assert_eq!(turn.receipts[0].0, pending);
            assert_eq!(turn.receipts[0].1["source_pending"], true);
            continue;
        }
        assert_eq!(turn.result["outcome"], "completed");
        assert_eq!(turn.prompts, Some(1));
        if !thread || !source {
            assert!(turn.receipts.is_empty());
            continue;
        }
        let [reservation, confirmation] = turn.receipts.as_slice() else {
            panic!("expected reservation then confirmation");
        };
        assert_eq!(reservation.0, pending);
        assert_eq!(reservation.1["source_pending"], true);
        assert_ne!(reservation.1["thread_id"], turn.started);
        assert_eq!(confirmation.0, "source-thread:hop:claude");
        let saved = &confirmation.1["source_continuation"];
        assert_eq!(saved["thread_id"], confirmation.1["thread_id"]);
        assert_ne!(saved["thread_id"], reservation.1["thread_id"]);
        assert_eq!(saved["runtime"], "claude");
        assert_eq!(saved["model"], "side");
        assert_eq!(saved["reasoning_effort"], "high");
        assert_eq!(saved["epoch"], json!(["room", 2]));
    }
    Ok(())
}

#[tokio::test]
async fn refusing_the_known_acp_session_stops_work_before_the_prompt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut row = claim("acp", "codex", "limit");
    row["config"]["fallback"] = json!({"runtime":"antigravity","model":"gemini-4-neon"});
    let key = "source-thread:acp:antigravity";
    let turn = run(&root, row, true, true, Some(key)).await?;
    let [pending, confirmed] = turn.receipts.as_slice() else {
        panic!("expected exactly two pre-prompt receipts");
    };
    assert_eq!(pending.0, "source-pending:acp:antigravity");
    assert_eq!(confirmed.0, key);
    assert_eq!(pending.1["thread_id"], confirmed.1["thread_id"]);
    assert_eq!(turn.result["outcome"], "failed");
    assert_eq!(
        turn.result["text"],
        "Fallback session could not be reserved"
    );
    Ok(())
}

#[tokio::test]
async fn jobless_busy_source_is_announced_but_cannot_request_resumption() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut row = claim("busy", "claude", "limit");
    row["config"]["fallback"] =
        json!({"runtime":"codex","model":"side","synthetic_case":"busy-after"});
    let turn = run(&root, row, true, true, None).await?;
    let [primary, pending, confirmed] = turn.receipts.as_slice() else {
        panic!("expected primary update then fallback reservation and confirmation");
    };
    assert_eq!(primary.0, "thread:busy");
    assert_eq!(pending.0, "source-pending:busy:codex");
    assert_eq!(confirmed.0, "source-thread:busy:codex");
    assert_eq!(pending.1["thread_id"], confirmed.1["thread_id"]);
    assert_eq!(confirmed.1["source_continuation"]["runtime"], "codex");
    assert_eq!(turn.result["outcome"], "failed");
    assert!(turn.result.get("primary_limited").is_none());
    assert!(turn.result.get("source_continuation").is_none());
    assert!(turn.result.get("continues").is_none());
    Ok(())
}

#[tokio::test]
async fn codex_waits_for_saved_compaction_and_replaces_only_a_failed_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    // The fixture case participates in the account key. Give successful
    // and failed maintenance independent histories with stable keys.
    let job = |id| claim(id, "codex", "compact-saved");
    let first = run(&root, job("initial"), false, false, None).await?;
    assert_eq!(first.methods, ["thread/start", "turn/start"]);
    assert_eq!(first.result["outcome"], "completed");

    let mut shorten = job("shorten");
    shorten["config"]["compact_first"] = json!(true);
    let saved = run(&root, shorten, false, false, None).await?;
    assert_eq!(
        saved.methods,
        ["thread/resume", "thread/compact/start", "turn/start"]
    );
    assert_eq!(saved.started, first.started);
    assert_eq!(saved.result["outcome"], "completed");
    assert_eq!(saved.result["session"]["kind"], "resumed");
    assert_eq!(saved.result["session"]["why"], "compacted");

    // The server accepts the request and sends a success for another
    // thread before reporting that maintenance failed on this one.
    let root = tempfile::tempdir()?;
    let job = |id| claim(id, "codex", "compact-ended-failed");
    let first = run(&root, job("original"), false, false, None).await?;
    assert_eq!(first.methods, ["thread/start", "turn/start"]);
    assert_eq!(first.result["outcome"], "completed");
    let mut fail = job("failed");
    fail["config"]["compact_first"] = json!(true);
    let fresh = run(&root, fail, false, false, None).await?;
    assert_eq!(
        fresh.methods,
        [
            "thread/resume",
            "thread/compact/start",
            "thread/start",
            "turn/start"
        ]
    );
    assert_ne!(fresh.started, first.started);
    assert_eq!(fresh.result["outcome"], "completed");
    assert_eq!(fresh.result["session"]["kind"], "new");
    assert_eq!(fresh.result["session"]["why"], "compact_failed");
    assert_eq!(fresh.result["session"]["detail"], "context too large");
    assert!(
        fresh
            .diagnostics
            .iter()
            .any(|text| text.contains("could not be compacted"))
    );

    let next = run(&root, job("ordinary"), false, false, None).await?;
    assert_eq!(next.methods, ["thread/resume", "turn/start"]);
    assert_eq!(next.started, fresh.started);
    assert_eq!(next.result["outcome"], "completed");
    assert_eq!(next.result["session"]["kind"], "resumed");
    assert!(next.result["session"]["why"].is_null());
    Ok(())
}

#[tokio::test]
async fn required_compaction_does_not_touch_or_replace_the_wrong_thread() -> Result<()> {
    let root = tempfile::tempdir()?;
    let job = |id| claim(id, "codex", "compact-ended-failed");
    let first = run(&root, job("first"), true, false, None).await?;
    assert_eq!(first.result["outcome"], "completed");
    let request = |id, thread: &Value| {
        let mut row = job(id);
        row["continue_thread"] = thread.clone();
        row["config"]["compact_first"] = json!(true);
        row
    };

    let different = json!("different");
    let wrong = run(&root, request("wrong", &different), true, false, None).await?;
    assert_eq!(wrong.started, different);
    assert_eq!(wrong.result["outcome"], "interrupted");
    assert!(wrong.methods.is_empty());
    assert!(wrong.receipts.is_empty());

    // Now the same request names the actual thread. Its failed compaction
    // must not silently turn a required continuation into a new session.
    let failed = run(
        &root,
        request("required", &first.started),
        true,
        false,
        None,
    )
    .await?;
    assert_eq!(failed.started, first.started);
    assert_eq!(failed.result["outcome"], "interrupted");
    assert_eq!(failed.methods, ["thread/resume", "thread/compact/start"]);
    assert!(failed.receipts.is_empty());

    let next = run(&root, job("next"), true, false, None).await?;
    assert_eq!(next.started, first.started);
    assert_eq!(next.methods, ["thread/resume", "turn/start"]);
    assert_eq!(next.result["outcome"], "completed");
    assert!(next.receipts.is_empty());
    Ok(())
}
