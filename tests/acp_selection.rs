//! Synthetic ACP handshakes and a managed restart through the loopback hub.
use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};
use uuid::Uuid;

fn adapter(level: &str) -> Adapter {
    Adapter::new(
        "agy",
        json!({"thread_id":"saved","model":"demo-low","reasoning_effort":level}),
    )
    .unwrap()
}

fn reply(a: &mut Adapter, id: u64, result: Value) -> Vec<Effect> {
    a.receive(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn write(id: u64, method: &str, params: Value) -> Effect {
    Effect::Write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
}

fn set(id: u64, key: &str, value: &str) -> Effect {
    write(
        id,
        "session/set_config_option",
        json!({"sessionId":"saved","configId":key,"value":value}),
    )
}

fn prompt(id: u64, text: &str) -> Effect {
    write(
        id,
        "session/prompt",
        json!({"sessionId":"saved","prompt":[{"type":"text","text":text}]}),
    )
}

fn open(a: &mut Adapter, text: &str) {
    let begin = a.begin(text);
    assert!(matches!(&begin[..], [Effect::Event(_), Effect::Write(w)]
        if w["method"] == "initialize" && w["id"] == 1));
    let caps = json!({"agentCapabilities":{"sessionCapabilities":{"resume":{}}}});
    assert_eq!(
        reply(a, 1, caps),
        [write(
            2,
            "authenticate",
            json!({"methodId":"oauth-personal"})
        )]
    );
    assert_eq!(
        reply(a, 2, json!({})),
        [write(
            3,
            "session/resume",
            json!({"sessionId":"saved","cwd":".","mcpServers":[]})
        )]
    );
}

fn menu(model: &str, level: &str) -> Value {
    json!({"configOptions":[
        {"type":"select","id":"model","currentValue":model,
            "options":[{"value":"other"},{"value":"demo"}]},
        {"type":"select","id":"depth","category":"thought_level","currentValue":level,
            "options":[{"value":"low"},{"value":"medium"}]}
    ]})
}

fn failed(a: &Adapter, batch: Vec<Effect>) -> Value {
    let [Effect::Event(error), Effect::Event(idle)] = &batch[..] else {
        panic!("expected only failure and idle");
    };
    assert_eq!(error["kind"], "turn_failed");
    assert_eq!(idle["state"], "idle");
    assert_eq!(a.thread_id(), Some("saved"));
    assert!(a.confirmed() && !a.active());
    error.clone()
}

#[test]
fn recovery_requires_provider_evidence_for_both_choices_and_stops_on_drift() {
    for case in [
        "no list",
        "no model",
        "no level",
        "unsupported",
        "bare effort",
        "wrong effort",
        "wrong model",
        "untyped effort",
    ] {
        let level = if case == "unsupported" {
            "max"
        } else {
            "medium"
        };
        let mut a = adapter(level);
        open(&mut a, "withhold");
        assert_eq!(reply(&mut a, 3, json!({})), [set(4, "model", "demo")]);
        let mut options = menu("demo", "low");
        match case {
            "no list" => options = json!({}),
            "no model" => options["configOptions"][0]["type"] = json!("boolean"),
            "no level" => options["configOptions"].as_array_mut().unwrap().truncate(1),
            _ => (),
        }
        let mut batch = reply(&mut a, 4, options);
        if matches!(
            case,
            "bare effort" | "wrong effort" | "wrong model" | "untyped effort"
        ) {
            assert_eq!(batch, [set(5, "depth", "medium")]);
            let mut result = menu("demo", "medium");
            match case {
                "bare effort" => result = json!({}),
                "wrong effort" => result = menu("demo", "low"),
                "wrong model" => result = menu("other", "medium"),
                _ => result["configOptions"][1]["type"] = Value::Null,
            }
            batch = reply(&mut a, 5, result);
        }
        let error = failed(&a, batch);
        assert!(error["error"].as_str().unwrap().contains("model list"));
        assert!(reply(&mut a, 5, menu("demo", "medium")).is_empty());
        assert!(a.exit(1, "").is_empty());

        open(&mut a, "retry");
        assert_eq!(reply(&mut a, 3, json!({})), [set(4, "model", "demo")]);
        let next = reply(&mut a, 4, menu("demo", "medium"));
        if case == "unsupported" {
            failed(&a, next);
        } else {
            assert_eq!(next, [prompt(5, "retry")]);
        }
    }
}

#[test]
fn refused_selection_preserves_failure_details_and_reopens_on_the_saved_id() {
    for key in ["model", "depth"] {
        let mut a = adapter("medium");
        open(&mut a, "withhold");
        assert_eq!(reply(&mut a, 3, json!({})), [set(4, "model", "demo")]);
        let id = if key == "model" {
            4
        } else {
            assert_eq!(
                reply(&mut a, 4, menu("demo", "low")),
                [set(5, key, "medium")]
            );
            5
        };
        let batch = a.receive(json!({"id":id,"error":{"code":-32602,
            "message":"quota exhausted: retryDelay=10s"}}));
        let error = failed(&a, batch);
        let message = error["error"].as_str().unwrap();
        assert!(message.contains("set_config_option"));
        assert_eq!(error["limit"], true);
        assert!(error["resets_at"].is_string());
        assert!(a.exit(1, "").is_empty());
        open(&mut a, "again");
        assert_eq!(reply(&mut a, 3, json!({})), [set(4, "model", "demo")]);
        assert_eq!(
            reply(&mut a, 4, menu("demo", "medium")),
            [prompt(5, "again")]
        );
    }
}

#[test]
fn an_untyped_resume_cannot_skip_discovery_and_legacy_model_can_confirm_both() {
    let mut a = adapter("medium");
    open(&mut a, "go");
    let mut untyped = menu("demo", "medium");
    untyped["configOptions"][0]
        .as_object_mut()
        .unwrap()
        .remove("type");
    assert_eq!(reply(&mut a, 3, untyped), [set(4, "model", "demo")]);
    let legacy = |current: &str| {
        json!({"configOptions":[{"type":"select","id":"model","currentValue":current,
            "options":[{"value":"demo","options":[{"value":"demo-medium"}]}]}]})
    };
    assert_eq!(
        reply(&mut a, 4, legacy("other")),
        [set(5, "model", "demo-medium")]
    );
    assert_eq!(reply(&mut a, 5, legacy("demo-medium")), [prompt(6, "go")]);
    reply(&mut a, 6, json!({"stopReason":"end_turn"}));
    let warm = a.begin("next");
    assert_eq!(&warm[1..], &[prompt(7, "next")]);
}

#[test]
fn a_bare_model_change_is_usable_only_when_the_resume_listed_its_choices() {
    for listed in [true, false] {
        let mut a = adapter("medium");
        open(&mut a, "work");
        let mut id = 3;
        if !listed {
            assert_eq!(reply(&mut a, id, json!({})), [set(4, "model", "demo")]);
            id += 1;
        }
        assert_eq!(
            reply(&mut a, id, menu("other", "low")),
            [set(id + 1, "model", "demo")]
        );
        assert_eq!(
            reply(&mut a, id + 1, json!({})),
            [set(id + 2, "depth", "medium")]
        );
        let batch = reply(&mut a, id + 2, menu("demo", "medium"));
        if listed {
            assert_eq!(batch, [prompt(id + 3, "work")]);
        } else {
            failed(&a, batch);
        }
    }
}

#[derive(Default)]
struct Hub {
    queue: VecDeque<Value>,
    started: Vec<Value>,
    completed: Vec<Value>,
}

async fn handle(
    State(state): State<Arc<Mutex<Hub>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = state.lock().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => {
            let ready = hub.started.len() == hub.completed.len()
                && body["busy_lanes"].as_array().is_none_or(Vec::is_empty);
            let claim = ready.then(|| hub.queue.pop_front()).flatten();
            json!({"attempt":claim})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => {
            hub.started.push(body["thread_id"].clone());
            json!({"started":true})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "events"] => {
            let events = body["events"].as_array().unwrap();
            json!({"ack_seq":events.last().unwrap()["seq"]})
        }
        ["attempts", _, "complete"] => {
            hub.completed.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn managed_selection_failure_retires_the_worker_and_preserves_the_binding() -> Result<()> {
    for (case, reason) in [
        ("acp-refuse-model", "session/set_config_option"),
        ("acp-bare-effort", "model list"),
        ("acp-refuse-replacement", "Replacement refused"),
    ] {
        let root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let config = root.path().join("runner.json");
        std::fs::write(
            &config,
            json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
        )?;
        let state = Arc::new(Mutex::new(Hub::default()));
        let app = Router::new()
            .route("/api/v2/{*path}", post(handle))
            .route(
                "/api/v2/runners/desired",
                get(|| async { Json(json!({"features":{"run_session":true,"run_timings":true}})) }),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let claim = |id: &str| {
            json!({"id":id,"lane":"main","bot":"test","lease_seconds":60,
                "config":{"runtime":"antigravity","model":"demo",
                    "reasoning_effort":"medium","synthetic_case":case},
                "message":{"id":id,"from_actor":"human:test","body":"hello"},
                "conversation":{"id":"room"}})
        };
        let run = || async {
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
            assert!(output.status.success());
            Ok::<_, anyhow::Error>(())
        };

        // A new session has no menu and needs no discovery. Restart the
        // runner once to force a cold load, then retry in the same runner.
        state.lock().unwrap().queue.push_back(claim("initial"));
        run().await?;
        let saved = {
            let mut hub = state.lock().unwrap();
            assert_eq!(hub.completed[0]["outcome"], "completed");
            let saved = hub.started[0].clone();
            Uuid::parse_str(saved.as_str().unwrap())?;
            let mut required = claim("required");
            required["continue_thread"] = saved.clone();
            let mut resume = claim("resume");
            resume["history"] = json!([
                {"id":"prior","from_actor":"bot:test","body":"earlier public fixture"},
                {"id":"private","body":"limited fixture","audience_limited":true}
            ]);
            hub.queue.extend([resume, required]);
            saved
        };
        run().await?;
        server.abort();
        let hub = state.lock().unwrap();
        // A replacement changes the provider conversation, not the thread.
        assert_eq!(hub.started, [saved.clone(), saved.clone(), saved]);
        assert_eq!(hub.completed.len(), 3);
        for (index, result) in hub.completed.iter().enumerate().skip(1) {
            assert_eq!(result["outcome"], "failed");
            let reason = if case == "acp-refuse-replacement" && index == 2 {
                "No conversation found"
            } else {
                reason
            };
            assert!(result["text"].as_str().unwrap().contains(reason));
            assert!(!result.to_string().contains("fixture-canary"));
            assert_eq!(result["session"]["kind"], "resumed");
            assert_eq!(result["timings"]["warm"], false);
        }
    }
    Ok(())
}
