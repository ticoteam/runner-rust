//! Refusals from Codex's managed requirements. The first tests exchange
//! synthetic frames in memory. The managed tests start the development runner
//! against a loopback hub and need the fixture cases and turn hooks listed in
//! docs/codex_requirements.md.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    hub::Hub,
    providers::{Adapter, Effect},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const POLICY: &str = "invalid thread settings override: invalid value for `approval_policy`: `Granular(Synthetic { rules: false })` is not in the allowed set [Never]";
const SANDBOX: &str =
    "invalid value for `sandbox_mode`: `DangerFullAccess` is not in the allowed set [ReadOnly]";

fn write(batch: &[Effect]) -> &Value {
    let [Effect::Write(frame)] = batch else {
        panic!("expected one outgoing frame, got {batch:?}")
    };
    frame
}

fn failed(batch: &[Effect]) -> &Value {
    let [Effect::Event(row)] = batch else {
        panic!("expected only a failure, got {batch:?}")
    };
    assert_eq!(row["kind"], "turn_failed");
    row
}

fn refuse(host: &mut Adapter, request: &Value, message: &str) -> Vec<Effect> {
    host.receive(json!({"id":request["id"],"error":{"code":-32600,"message":message}}))
}

/// The adapter and the request that opens its thread.
fn opening(settings: Value) -> (Adapter, Value) {
    let mut host = Adapter::new("codex", settings).unwrap();
    let init = host.begin("Synthetic prompt");
    let batch = host.receive(json!({"id":write(&init)["id"],"result":{}}));
    let [Effect::Write(_), Effect::Write(open)] = &batch[..] else {
        panic!("missing thread request in {batch:?}")
    };
    let open = open.clone();
    (host, open)
}

/// The adapter with a thread and the turn request it has just written.
fn prompted() -> (Adapter, Value) {
    let (mut host, open) = opening(json!({}));
    let batch = host.receive(json!({"id":open["id"],"result":{"thread":{"id":"main"}}}));
    let start = write(&batch).clone();
    assert_eq!(start["method"], "turn/start");
    (host, start)
}

fn managed(row: &Value, setting: &str) {
    let reason = row["error"].as_str().unwrap();
    assert!(reason.contains(setting), "{reason}");
    assert!(reason.contains("requirements.toml"), "{reason}");
    assert_eq!(row["class"], "validation_error");
    assert_eq!(row["code"], "codex_requirements");
    assert_eq!(row["retryable"], false);
    assert_eq!(row["limit"], false);
    assert!(row.get("auth_rejected").is_none());
}

#[test]
fn a_refused_setting_is_named_without_its_private_contents() {
    let long = format!(
        "invalid value for `sandbox_mode`: `WorkspaceWrite {{ writable_roots: [\"/synthetic/private`{}\"] }}` is not in the allowed set [ReadOnly]",
        "x".repeat(600)
    );
    for (message, setting) in [
        (POLICY, "approval policy `Granular`"),
        (SANDBOX, "sandbox mode `DangerFullAccess`"),
        (
            "invalid value for `approval_policy`: `Never` is not in the allowed set [OnRequest]",
            "approval policy `Never`",
        ),
        (long.as_str(), "sandbox mode `WorkspaceWrite`"),
    ] {
        let (mut host, start) = prompted();
        let batch = refuse(&mut host, &start, message);
        let row = failed(&batch);
        managed(row, setting);
        assert!(!row.to_string().contains("private"), "{row}");
        assert_eq!(host.codex_requirement(), row["error"].as_str());
        assert!(!host.active());
    }
}

#[test]
fn an_unrelated_refusal_keeps_its_own_words() {
    for message in [
        "unrelated internal error",
        "invalid value for `model`: `demo` is not in the allowed set [other]",
        "invalid value for `sandbox_mode`: `Demo` is malformed",
        "invalid value for `sandbox_mode`: `/synthetic/path` is not in the allowed set [ReadOnly]",
    ] {
        let (mut host, start) = prompted();
        let batch = refuse(&mut host, &start, message);
        let row = failed(&batch);
        assert_eq!(row["error"], message);
        assert_ne!(row["code"], "codex_requirements");
        assert!(host.codex_requirement().is_none());
    }
}

#[test]
fn a_refused_thread_is_not_retried_or_replaced() {
    for (settings, method) in [
        (json!({}), "thread/start"),
        (json!({"thread_id":"saved"}), "thread/resume"),
        (json!({"fork_from":"base"}), "thread/fork"),
    ] {
        let saved = settings["thread_id"].as_str().map(str::to_owned);
        let (mut host, open) = opening(settings);
        assert_eq!(open["method"], method);
        let batch = refuse(&mut host, &open, SANDBOX);
        let row = failed(&batch);
        managed(row, "sandbox mode `DangerFullAccess`");
        // The caller that opens sessions discards events and reads these.
        assert_eq!(host.codex_requirement(), row["error"].as_str());
        assert_eq!(host.codex_refusal(), row["error"].as_str());
        assert_eq!(host.thread_id(), saved.as_deref());
        let late = json!({"id":open["id"],"result":{"thread":{"id":"late"}}});
        assert!(host.receive(late).is_empty());
        assert_eq!(host.thread_id(), saved.as_deref());
    }
}

#[tokio::test]
async fn a_refused_task_goal_sends_no_plain_turn_and_leaves_no_receipt() -> Result<()> {
    // A task goal is taken from the claim, so this address is never used.
    let hub = Hub::new("http://127.0.0.1:65535")?;
    let goal = json!({"id":"g","updated_at":"one","status":"active","objective":"Finish"});
    let attempt = json!({"id":"demo","message":{"id":"m","body":"Work"},"chat_goal":goal,
        "task":{"id":"t","goal":{"goal_id":"g","objective":"Finish"}}});
    for goal_accepted in [false, true] {
        let (mut host, start) = prompted();
        host.receive(json!({"id":start["id"],"result":{"turn":{"id":"one"}}}));
        for (method, turn) in [
            ("turn/started", json!({"id":"one"})),
            ("turn/completed", json!({"id":"one","status":"completed"})),
        ] {
            host.receive(json!({"method":method,"params":{"threadId":"main","turn":turn}}));
        }
        assert!(host.confirmed() && !host.active());

        let batch = host.begin("Work");
        let batch = host.sync_goal(&hub, &attempt, None, batch).await;
        let mut request = write(&batch).clone();
        assert_eq!(request["method"], "thread/goal/set");
        if goal_accepted {
            let batch = host.receive(json!({"id":request["id"],
                "result":{"goal":{"objective":"Finish","status":"active"}}}));
            request = write(&batch).clone();
            assert_eq!(request["method"], "turn/start");
        }
        let batch = refuse(&mut host, &request, POLICY);
        managed(failed(&batch), "approval policy `Granular`");
        // A receipt would tell the next attempt that the goal is already set.
        assert!(host.goal_revision().is_none(), "accepted: {goal_accepted}");
    }
    Ok(())
}

#[test]
fn a_later_turn_starts_without_the_earlier_refusal() {
    let (mut host, start) = prompted();
    refuse(&mut host, &start, POLICY);
    assert!(host.codex_requirement().is_some());
    let batch = host.begin("Next");
    assert_eq!(write(&batch)["method"], "turn/start");
    assert!(host.codex_requirement().is_none());
    // A warm thread still accepts answers after a refused turn.
    let id = write(&batch)["id"].clone();
    host.receive(json!({"id":id,"result":{"turn":{"id":"two"}}}));
    assert_eq!(host.turn_id(), Some("two"));
}

#[derive(Default)]
struct Turn {
    claim: Option<Value>,
    started: usize,
    methods: Vec<String>,
    events: Vec<Value>,
    results: Vec<Value>,
}

async fn handle(
    State(state): State<Arc<Mutex<Turn>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut turn = state.lock().unwrap();
    let route: Vec<_> = path.split('/').collect();
    Json(match route.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":turn.claim.take()}),
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => {
            turn.started += 1;
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            turn.events
                .extend_from_slice(body["events"].as_array().unwrap());
            json!({"ack_seq":turn.events.len()})
        }
        ["attempts", _, "capture"] => {
            for line in body["frames"].as_str().unwrap().lines() {
                let row: Value = serde_json::from_str(line).unwrap();
                if row["dir"] == "out"
                    && let Some(method) = row["frame"]["method"].as_str()
                    && matches!(method, "thread/start" | "thread/resume" | "turn/start")
                {
                    turn.methods.push(method.to_owned());
                }
            }
            json!({})
        }
        ["attempts", _, "complete"] => {
            turn.results.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

/// Run one claim to its only completion.
async fn run(mut config: Value) -> Result<Turn> {
    config["capture_stream"] = json!("on");
    let root = tempfile::tempdir()?;
    let state = Arc::new(Mutex::new(Turn {
        claim: Some(
            json!({"id":"turn","job_id":"job","bot":"ops","lane":"task:work",
            "lease_seconds":60,"session_epoch":0,"conversation":{"id":"room","kind":"task"},
            "task":{"id":"work","title":"Synthetic"},
            "message":{"id":"m","from_actor":"human:test","body":"question"},"config":config}),
        ),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(handle))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_failure":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let path = root.path().join("runner.json");
    std::fs::write(
        &path,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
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
    let output = result??;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let turn = std::mem::take(&mut *state.lock().unwrap());
    assert_eq!(turn.results.len(), 1);
    Ok(turn)
}

impl Turn {
    fn texts(&self, kind: &str, field: &str) -> Vec<&str> {
        self.events
            .iter()
            .filter(|e| e["kind"] == kind)
            .filter_map(|e| e["payload"][field].as_str())
            .collect()
    }

    /// The reason appears as an error and not as an anonymous crash.
    fn told(&self, setting: &str) {
        let errors = self.texts("error", "error");
        assert!(errors.iter().any(|e| e.contains(setting)), "{errors:?}");
        let notes = self.texts("diagnostic", "text");
        assert!(
            !notes
                .iter()
                .any(|n| n.contains("fallback harness interrupted")),
            "{notes:?}"
        );
    }

    /// A primary that fails for good names the requirement in its result.
    fn ended(&self, setting: &str) {
        let body = &self.results[0];
        assert_eq!(body["outcome"], "failed", "{body}");
        assert!(body["text"].as_str().unwrap().contains(setting), "{body}");
        for key in ["retryable", "fallback", "limited"] {
            assert!(body.get(key).is_none(), "{body}");
        }
        assert_eq!(
            body["failure"],
            json!({"kind":"validation_error","code":"codex_requirements",
                "retryable":false,"capacity":false})
        );
        self.told(setting);
    }
}

/// A Codex primary with somewhere to go, which it must not use.
fn primary(case: &str) -> Value {
    json!({"runtime":"codex","model":"primary","synthetic_case":case,
        "fallback":{"harness":"claude","model":"side"}})
}

/// A limited Claude primary whose Codex fallback is refused.
fn hop(case: &str) -> Value {
    json!({"runtime":"claude","model":"primary","synthetic_case":"limit",
        "fallback":{"harness":"codex","model":"side","synthetic_case":case}})
}

const CASES: [(&str, &str, &[&str]); 2] = [
    (
        "requirements-turn",
        "approval policy `Granular`",
        &["thread/start", "turn/start"],
    ),
    (
        "requirements-thread",
        "sandbox mode `DangerFullAccess`",
        &["thread/start"],
    ),
];

#[tokio::test]
async fn managed_turn_refusal_fails_once_with_its_reason() -> Result<()> {
    let (case, setting, methods) = CASES[0];
    let turn = run(primary(case)).await?;
    turn.ended(setting);
    assert_eq!(turn.methods, methods);
    assert_eq!(turn.started, 1);
    Ok(())
}

#[tokio::test]
async fn managed_thread_refusal_fails_unstarted_with_its_reason() -> Result<()> {
    let (case, setting, methods) = CASES[1];
    let turn = run(primary(case)).await?;
    turn.ended(setting);
    assert_eq!(turn.methods, methods);
    assert_eq!(turn.started, 0);
    Ok(())
}

#[tokio::test]
async fn managed_fallback_refusal_keeps_the_primary_limit() -> Result<()> {
    for (case, setting, methods) in CASES {
        let turn = run(hop(case)).await?;
        let body = &turn.results[0];
        assert_eq!(body["outcome"], "failed", "{case} {body}");
        assert_eq!(body["limited"], true, "{case} {body}");
        assert_ne!(
            body["failure"]["code"], "codex_requirements",
            "{case} {body}"
        );
        assert!(body.get("fallback").is_none(), "{case} {body}");
        turn.told(setting);
        assert_eq!(turn.methods, methods, "{case}");
        assert_eq!(turn.started, 1);
    }
    Ok(())
}

#[tokio::test]
async fn managed_held_fallback_refusal_waits_and_says_why() -> Result<()> {
    for (case, setting, methods) in CASES {
        let mut config = hop(case);
        config["primary_held"] = json!("2099-01-01T00:00:00Z");
        let turn = run(config).await?;
        let body = &turn.results[0];
        assert_eq!(body["outcome"], "failed", "{case} {body}");
        assert_eq!(body["limited"], true, "{case} {body}");
        assert!(body.get("fallback").is_none(), "{case} {body}");
        let text = body["text"].as_str().unwrap();
        assert!(
            text.contains("login held") && text.contains(setting),
            "{case} {text}"
        );
        turn.told(setting);
        assert_eq!(turn.methods, methods, "{case}");
    }
    Ok(())
}
