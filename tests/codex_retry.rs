//! Synthetic JSON-RPC turns on a paused monotonic clock. The managed case
//! below uses a real pipe, a loopback hub and a shortened fixture timer.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    accounts::Accounts,
    providers::{Adapter, Effect},
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    process::Command,
    time::{Instant, advance, timeout},
};

fn active() -> Adapter {
    let mut host = Adapter::new("codex", json!({})).unwrap();
    host.begin("Synthetic prompt");
    host.receive(json!({"id":1,"result":{}}));
    host.receive(json!({"id":2,"result":{"thread":{"id":"main"}}}));
    host.receive(json!({"id":3,"result":{"turn":{"id":"first"}}}));
    host.receive(json!({"method":"turn/started","params":{"threadId":"main",
        "turn":{"id":"first"}}}));
    assert!(host.confirmed());
    host
}

fn notice(thread: &str, turn: &str, error: Value) -> Value {
    json!({"method":"error","params":{"threadId":thread,"turnId":turn,
        "willRetry":true,"error":error}})
}

fn completion(error: Value) -> Value {
    json!({"method":"turn/completed","params":{"threadId":"main",
        "turn":{"id":"first","status":"failed","error":error}}})
}

fn only_event(effects: Vec<Effect>, kind: &str) -> Value {
    let [Effect::Event(row)] = &effects[..] else {
        panic!("unexpected batch {effects:?}")
    };
    assert_eq!(row["kind"], kind);
    row.clone()
}

fn expired(host: &mut Adapter, thread: &str, turn: &str) -> Value {
    let batch = host.expire_codex_retries();
    let [Effect::Event(row), Effect::Write(request)] = &batch[..] else {
        panic!("expected a failure and interrupt, got {batch:?}")
    };
    assert_eq!(row["kind"], "turn_failed");
    assert_eq!(row["thread_id"], thread);
    assert_eq!(row["turn_id"], turn);
    assert_eq!(request["method"], "turn/interrupt");
    assert_eq!(request["params"], json!({"threadId":thread,"turnId":turn}));
    assert!(host.expire_codex_retries().is_empty());
    assert!(host.codex_retry_pending());
    row.clone()
}

#[tokio::test(start_paused = true)]
async fn first_notice_fixes_the_deadline_and_last_notice_decides_the_failure() {
    let mut host = active();
    let first = Instant::now();
    host.receive(notice("main", "first", json!({"message":"Reconnecting"})));
    advance(Duration::from_secs(500)).await;
    for kind in ["subAgentActivity", "userMessage", "contextCompaction"] {
        host.receive(json!({"method":"item/started","params":{"threadId":"main",
            "turnId":"first","item":{"type":kind,"agentThreadId":"child"}}}));
    }
    host.receive(
        json!({"method":"item/completed","params":{"threadId":"main",
        "turnId":"first","item":{"type":"commandExecution","id":"tool"}}}),
    );
    let detail = json!({"message":"Reconnecting","additionalDetails":"  Last retry  ",
        "codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}}});
    let row = only_event(host.receive(notice("main", "first", detail)), "error");
    assert_eq!(row["error"], "Last retry");
    assert!(row["code"].is_null() && row["auth_rejected"].is_null());
    assert_eq!(
        host.codex_retry_deadline(),
        Some(first + Duration::from_secs(600))
    );
    advance(Duration::from_secs(99)).await;
    assert!(host.expire_codex_retries().is_empty());
    advance(Duration::from_secs(1)).await;
    let failed = expired(&mut host, "main", "first");
    let text = failed["error"].as_str().unwrap();
    assert!(text.starts_with("Last retry") && text.contains("10 minutes"));
    assert_eq!(failed["code"], "api_error_401");
    assert_eq!(failed["class"], "permission_error");
    assert_eq!(failed["auth_rejected"], true);
    assert!(!host.active());
    assert!(host.codex_retry_deadline().is_none());
    assert!(
        host.receive(completion(json!({"message":"late"})))
            .is_empty()
    );
    assert!(!host.codex_retry_pending());
    assert!(host.receive(notice("main", "first", json!({}))).is_empty());
}

#[tokio::test(start_paused = true)]
async fn only_model_progress_or_a_terminal_frame_cancels_a_run() {
    for method in [
        "item/agentMessage/delta",
        "item/reasoning/summaryTextDelta",
        "item/reasoning/textDelta",
        "item/plan/delta",
        "item/started",
    ] {
        let mut host = active();
        let retry = notice("main", "first", json!({"message":"reconnecting"}));
        host.receive(retry.clone());
        advance(Duration::from_secs(300)).await;
        host.receive(json!({"method":method,"params":{"threadId":"main",
            "turnId":"first","delta":"back","item":{"type":"reasoning"}}}));
        assert!(!host.codex_retry_pending(), "{method}");
        host.receive(retry);
        advance(Duration::from_secs(599)).await;
        assert!(host.expire_codex_retries().is_empty(), "{method}");
        advance(Duration::from_secs(1)).await;
        expired(&mut host, "main", "first");
    }
    for end in [
        completion(json!({"message":"done"})),
        json!({"method":"error","params":{"threadId":"main","turnId":"first",
            "willRetry":false,"error":{"message":"done"}}}),
    ] {
        let mut host = active();
        host.receive(notice("main", "first", json!({"message":"retry"})));
        host.receive(end);
        assert!(!host.codex_retry_pending());
        advance(Duration::from_secs(601)).await;
        assert!(host.expire_codex_retries().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn parent_and_child_progress_are_independent() {
    let mut host = active();
    host.receive(json!({"method":"thread/started","params":{"thread":{
        "id":"child","parentThreadId":"main"}}}));
    host.receive(json!({"method":"turn/started","params":{"threadId":"child",
        "turn":{"id":"work"}}}));
    let parent = notice("main", "first", json!({"message":"parent"}));
    let child = notice("child", "work", json!({"message":"child"}));
    host.receive(parent.clone());
    host.receive(child.clone());
    advance(Duration::from_secs(200)).await;
    host.receive(json!({"method":"item/plan/delta","params":{
        "threadId":"child","turnId":"work","delta":"progress"}}));
    assert!(host.codex_retry_deadline().is_some());
    host.receive(child);
    host.receive(json!({"method":"item/agentMessage/delta","params":{
        "threadId":"main","turnId":"first","delta":"progress"}}));
    advance(Duration::from_secs(400)).await;
    assert!(host.expire_codex_retries().is_empty());
    host.receive(parent);
    advance(Duration::from_secs(200)).await;
    expired(&mut host, "child", "work");
    assert!(host.active());
    assert_eq!(host.turn_id(), Some("first"));
    let late = json!({"method":"turn/completed","params":{"threadId":"child",
        "turn":{"id":"work","status":"interrupted"}}});
    assert!(host.receive(late).is_empty());
    advance(Duration::from_secs(400)).await;
    expired(&mut host, "main", "first");
    host.receive(completion(json!({})));
    assert!(!host.codex_retry_pending());
}

#[test]
fn additional_details_and_structured_limits_apply_to_both_terminal_paths() {
    for (message, info, busy) in [
        ("Server busy", "serverOverloaded", true),
        (
            "Quota exceeded. Check your plan.",
            "serverOverloaded",
            false,
        ),
        ("Too many requests", "rateLimitExceeded", false),
        (
            "Rate limit. Retry in 3 seconds.",
            "rateLimitExceeded",
            false,
        ),
    ] {
        let error = json!({"message":"generic","additionalDetails":format!(" {message} "),
            "codexErrorInfo":info});
        let mut end = notice("main", "first", error.clone());
        end["params"]["willRetry"] = json!(false);
        for frame in [end, completion(error)] {
            let mut host = active();
            let row = only_event(host.receive(frame), "turn_failed");
            assert!(row["error"].as_str().unwrap().starts_with(message));
            assert_eq!(row["limit"], true);
            assert_eq!(host.can_retry_capacity(&row), busy);
            if info == "rateLimitExceeded" {
                assert_eq!(row["code"], "api_error_429");
                assert_eq!(row["class"], "usage_limit");
            }
        }
    }
    for (details, expected) in [
        ("  Model unavailable  ", "Model unavailable"),
        (" ", "generic"),
    ] {
        let error = json!({"message":"generic","additionalDetails":details});
        let mut end = notice("main", "first", error.clone());
        end["params"]["willRetry"] = json!(false);
        for frame in [end, completion(error)] {
            assert_eq!(
                only_event(active().receive(frame), "turn_failed")["error"],
                expected
            );
        }
    }
}

#[test]
fn only_terminal_refusals_suspend_the_matching_synthetic_login() -> Result<()> {
    let routing = "workspace routing discovery unauthorized (401)";
    for (detail, refused, coded) in [
        (
            json!({"message":routing,"codexErrorInfo":"other"}),
            true,
            true,
        ),
        (
            json!({"message":routing,"additionalDetails":"discovery error"}),
            true,
            true,
        ),
        (
            json!({"message":"timeout","codexErrorInfo":"unauthorized"}),
            true,
            true,
        ),
        (
            json!({"message":"unexpected status 401 Unauthorized"}),
            true,
            false,
        ),
        (
            json!({"message":"workspace routing discovery timed out"}),
            false,
            false,
        ),
        (
            json!({"message":"since logged out or signed in to another account",
            "codexErrorInfo":"unauthorized"}),
            false,
            false,
        ),
    ] {
        let config: Config = serde_json::from_value(json!({
            "synthetic":true,"url":"http://127.0.0.1:11001"
        }))?;
        let accounts = Accounts::new(&config)?;
        let lease = accounts.choose_at(&json!({}), &json!({"runtime":"codex"}), 10)?;
        let mut host = active();
        let retry = only_event(
            host.receive(notice("main", "first", detail.clone())),
            "error",
        );
        lease.try_record_at(&retry, 10)?;
        assert_eq!(accounts.readiness_at(11)["codex"]["authenticated"], "ready");
        let row = only_event(host.receive(completion(detail)), "turn_failed");
        assert_eq!(row["code"] == "api_error_401", coded, "{row}");
        assert_eq!(row["auth_rejected"] == true, refused, "{row}");
        assert_eq!(row["limit"], false);
        lease.try_record_at(&row, 11)?;
        let readiness = accounts.readiness_at(310);
        assert_eq!(readiness["codex"]["authenticated"] == "rejected", refused);
        assert_eq!(readiness["claude"]["authenticated"], "ready");
        assert_eq!(
            accounts.readiness_at(311)["codex"]["authenticated"],
            "ready"
        );
    }
    Ok(())
}

#[derive(Default)]
struct Attempt {
    claim: Option<Value>,
    started: bool,
    completions: Vec<Value>,
}

async fn hub(
    State(state): State<Arc<Mutex<Attempt>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut attempt = state.lock().unwrap();
    Json(match path.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":attempt.claim.take()}),
        "attempts/work/started" => {
            attempt.started = body["thread_id"].is_string();
            json!({"started":true})
        }
        "attempts/work/inputs" => json!({"messages":[]}),
        "attempts/work/renew" => json!({"lease_seconds":60}),
        "attempts/work/events" => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        "attempts/work/complete" => {
            attempt.completions.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn managed_expiry_interrupts_only_the_stalled_turn_and_persists_a_refusal() -> Result<()> {
    for case in ["retry-child", "retry-refused"] {
        let root = tempfile::tempdir()?;
        let attempt = Arc::new(Mutex::new(Attempt {
            claim: Some(json!({"id":"work","job_id":"job","bot":"ops","lane":"main",
                "conversation":{"id":"room"},
                "message":{"id":"request","body":"Hello","from_actor":"human:fixture"},
                "config":{"runtime":"codex","model":"fixture","synthetic_case":case}})),
            ..Default::default()
        }));
        let app = Router::new()
            .route("/api/v2/{*path}", post(hub))
            .route(
                "/api/v2/runners/desired",
                get(|| async { Json(json!({"features":{"run_session":true}})) }),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(attempt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let path = root.path().join("runner.json");
        state::write(
            &path,
            &json!({"synthetic":true,"url":format!("http://{}",listener.local_addr()?),
                "capacity":1,"integrations":{"fast_capacity_fixture":true}}),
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
                .arg(&path)
                .args(["run", "--once"])
                .output(),
        )
        .await;
        server.abort();
        ensure!(output??.status.success(), "managed {case} did not finish");
        let accounts = Accounts::open(&Config::open(&path)?)?;
        let status = accounts.readiness();
        let records = attempt.lock().unwrap();
        assert!(records.started);
        assert_eq!(records.completions.len(), 1);
        let result = &records.completions[0];
        if case == "retry-child" {
            assert_eq!(result["outcome"], "completed");
            assert_eq!(result["text"], "Parent continued");
            assert_eq!(status["codex"]["authenticated"], "ready");
        } else {
            assert_eq!(result["outcome"], "failed");
            assert!(result["text"].as_str().unwrap().contains("10 minutes"));
            assert_eq!(status["codex"]["authenticated"], "rejected");
            assert!(result["limited"].is_null());
        }
    }
    Ok(())
}
