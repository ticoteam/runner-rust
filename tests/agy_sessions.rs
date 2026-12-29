//! Managed ACP recovery with a fake CLI, isolated state and a loopback hub.
use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    continuity::{LostThread, Plan, settle},
    providers::{Adapter, Effect},
    state::Store,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

fn request(batch: &[Effect]) -> &Value {
    let [Effect::Write(frame)] = batch else {
        panic!("expected one ACP request");
    };
    frame
}

#[test]
fn folder_delivery_requires_an_advertised_capability_on_every_open() -> Result<()> {
    for method in ["session/new", "session/load", "session/resume"] {
        for advertised in [Value::Null, json!(true), json!({})] {
            let mut config = json!({"company_skills":"fixture-skills","cwd":"fixture-work"});
            let mut expected = json!({"cwd":"fixture-work","mcpServers":[]});
            if method != "session/new" {
                config["thread_id"] = json!("saved");
                expected["sessionId"] = json!("saved");
            }
            if advertised.is_object() {
                expected["additionalDirectories"] = json!(["fixture-skills"]);
            }
            let mut caps = json!({"loadSession":true,
                "sessionCapabilities":{"additionalDirectories":advertised}});
            if method == "session/resume" {
                caps["sessionCapabilities"]["resume"] = json!({});
            }
            let mut adapter = Adapter::new("agy", config)?;
            adapter.begin("fixture");
            adapter.receive(json!({"id":1,"result":{"agentCapabilities":caps}}));
            let batch = adapter.receive(json!({"id":2,"result":{}}));
            assert_eq!(request(&batch)["method"], method);
            assert_eq!(request(&batch)["params"], expected);
        }
    }
    Ok(())
}

#[test]
fn signature_refusals_only_count_on_the_deciding_prompt() -> Result<()> {
    let note = "messages.3.content.2.thinking.signature: Field required";
    for expired in [false, true] {
        let mut adapter = Adapter::new("agy", json!({}))?;
        adapter.begin("first");
        adapter.receive(json!({"id":1,"result":{"agentInfo":{"version":"1.5.0"}}}));
        adapter.receive(json!({"id":2,"result":{}}));
        adapter.receive(json!({"id":3,"result":{"sessionId":"demo"}}));
        adapter.receive(
            json!({"method":"session/update","params":{"sessionId":"demo",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"text":note}}}}),
        );
        if expired {
            assert_eq!(request(&adapter.steer("newest"))["id"], 5);
        }
        let failed = adapter.receive(json!({"id":4,"error":{
            "message":"invalid request","data":{"message":note}}}));
        if expired {
            assert!(failed.is_empty());
            adapter.receive(json!({"id":5,"result":{"stopReason":"end_turn"}}));
            assert!(adapter.confirmed());
            assert_eq!(adapter.thread_id(), Some("demo"));
        } else {
            assert!(matches!(&failed[..], [Effect::Event(e), Effect::Event(_)]
                if e["kind"] == "turn_failed" && !e.to_string().contains(note)));
            assert!(!adapter.confirmed());
            assert!(adapter.thread_id().is_none());
        }
    }
    Ok(())
}

fn claim(id: &str, model: &str, effort: &str) -> Value {
    json!({"id":id,"lane":"main","bot":"test","lease_seconds":60,
        "config":{"runtime":"antigravity","model":model,"reasoning_effort":effort},
        "message":{"id":id,"from_actor":"human:test","body":"hello"},
        "conversation":{"id":"room"}})
}

fn open(store: &Store, claim: &Value) -> Result<(Plan, Value)> {
    let mut settings = claim["config"].clone();
    let plan = Plan::open(store, claim, &mut settings, false)?;
    Ok((plan, settings))
}

#[test]
fn other_bindings_stay_isolated_and_unrelated_errors_keep_the_id() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut initial, _) = open(&store, &claim("initial", "one", "low"))?;
    assert!(open(&store, &claim("busy", "two", "high")).is_err());
    initial.stage(Some("saved"), "completed", &Value::Null)?;
    settle(&store, "initial", true)?;
    let (mut next, settings) = open(&store, &claim("next", "two", "high"))?;
    assert_eq!(next.key, initial.key);
    assert_eq!(settings["thread_id"], "saved");
    next.stage(Some("saved"), "failed", &json!("thinking signature check"))?;
    settle(&store, "next", true)?;
    let mut required = claim("required", "three", "medium");
    required["continue_thread"] = json!("saved");
    for field in ["runtime", "harness", "profile", "source", "subscription"] {
        let mut other = required.clone();
        other["config"][field] = json!("different");
        assert!(matches!(open(&store, &other), Err(e) if e.is::<LostThread>()));
    }
    assert_eq!(open(&store, &required)?.1["thread_id"], "saved");
    settle(&store, "required", true)?;
    required["session_fence"] = json!(1);
    assert!(matches!(open(&store, &required), Err(e) if e.is::<LostThread>()));
    Ok(())
}

#[test]
fn a_partial_replacement_retains_history_until_a_successful_turn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut first, _) = open(&store, &claim("first", "one", "high"))?;
    first.stage(Some("original"), "completed", &Value::Null)?;
    settle(&store, "first", true)?;
    let (mut changed, _) = open(&store, &claim("change", "one", "high"))?;
    changed.stage(Some("replacement"), "interrupted", &Value::Null)?;
    settle(&store, "change", true)?;
    let mut retry = claim("retry", "two", "medium");
    retry["continue_thread"] = json!("replacement");
    retry["moved_history"] = json!([
        {"id":"first","from_actor":"bot:test","body":"earlier public fixture"},
        {"id":"limited","body":"limited fixture","audience_limited":true}
    ]);
    let (mut replay, config) = open(&store, &retry)?;
    assert_eq!(config["thread_id"], "replacement");
    let prompt = replay.prompt(&retry);
    assert!(prompt.contains("earlier public fixture"));
    assert!(!prompt.contains("limited fixture"));
    replay.stage(Some("replacement"), "completed", &Value::Null)?;
    settle(&store, "retry", true)?;
    retry["id"] = json!("after");
    let (after, _) = open(&store, &retry)?;
    assert!(!after.prompt(&retry).contains("earlier public fixture"));
    Ok(())
}

#[derive(Default)]
struct Hub {
    queue: VecDeque<Value>,
    starts: Vec<Value>,
    results: Vec<Value>,
}

async fn receive(
    State(shared): State<Arc<Mutex<Hub>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = shared.lock().unwrap();
    Json(match route.split('/').collect::<Vec<_>>().as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => {
            let ready = hub.starts.len() == hub.results.len()
                && body["busy_lanes"].as_array().is_none_or(Vec::is_empty);
            let next = ready.then(|| hub.queue.pop_front()).flatten();
            json!({"attempt":next})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => {
            hub.starts.push(body["thread_id"].clone());
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        ["attempts", _, "complete"] => {
            hub.results.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn managed_settings_changes_resume_cold_and_broken_steps_require_new_history() -> Result<()> {
    for case in ["acp-broken", "acp-broken-silent"] {
        let root = tempfile::tempdir()?;
        let config = root.path().join("runner.json");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        std::fs::write(
            &config,
            json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
        )?;
        let shared = Arc::new(Mutex::new(Hub::default()));
        let app = Router::new()
            .route("/api/v2/{*path}", post(receive))
            .route(
                "/api/v2/runners/desired",
                get(|| async { Json(json!({"features":{"run_session":true,"run_timings":true}})) }),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(shared.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let run = || async {
            let output = timeout(
                Duration::from_secs(25),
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
        let turn = |id: &str, model: &str, effort: &str| {
            let mut row = claim(id, model, effort);
            row["config"]["synthetic_case"] = json!(case);
            row
        };
        shared.lock().unwrap().queue.extend([
            turn("initial", "first", "low"),
            turn("warm", "first", "low"),
        ]);
        run().await?;
        shared.lock().unwrap().queue.extend([
            turn("effort", "first", "xhigh"),
            turn("switch", "first", "medium"),
            turn("model", "second", "medium"),
            turn("return", "first", "low"),
            turn("damage", "damaged", "low"),
        ]);
        run().await?;
        {
            let mut hub = shared.lock().unwrap();
            assert_eq!(hub.results.len(), 7);
            let saved = hub.starts[0].clone();
            assert!(saved.is_string() && hub.starts.iter().all(|id| id == &saved));
            for (i, result) in hub.results.iter().enumerate() {
                assert_eq!(result["timings"]["warm"], i == 1, "{case} {i}");
                if i > 0 {
                    assert_eq!(result["session"]["kind"], "resumed");
                }
                if i == 6 {
                    assert_eq!(result["outcome"], "failed");
                    let text = result["text"].as_str().unwrap();
                    assert!(text.contains("rejected the saved conversation"));
                    assert!(!text.contains("signature"));
                } else {
                    assert_eq!(result["outcome"], "completed");
                }
            }
            let mut required = turn("required", "first", "medium");
            required["continue_thread"] = saved;
            let mut recover = turn("recover", "first", "medium");
            recover["message"]["body"] = json!("recover fixture");
            recover["history"] = json!([
                {"id":"return","from_actor":"bot:test","body":"earlier public fixture"},
                {"id":"limited","body":"limited fixture","audience_limited":true}
            ]);
            hub.queue
                .extend([required, recover, turn("again", "first", "medium")]);
        }
        {
            let db = Connection::open(root.path().join("runner-state/continuity.sqlite"))?;
            let row: (Option<String>, String) =
                db.query_row("SELECT thread,refusal FROM bindings", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            let thread = shared.lock().unwrap().starts[0].as_str().map(str::to_owned);
            assert_eq!(row, (thread, "resume_failed".to_owned()));
        }
        run().await?;
        server.abort();
        let hub = shared.lock().unwrap();
        assert_eq!(hub.results.len(), 10);
        assert_eq!(hub.results[7]["outcome"], "interrupted");
        assert_eq!(hub.starts[7], hub.starts[0]);
        assert_eq!(hub.starts[8], hub.starts[0]);
        assert_eq!(hub.results[8]["outcome"], "completed");
        assert_eq!(hub.results[8]["session"]["why"], "resume_failed");
        assert_eq!(hub.results[9]["outcome"], "completed");
        assert_eq!(hub.results[9]["timings"]["warm"], true);
        assert_eq!(hub.starts[9], hub.starts[8]);
    }
    Ok(())
}
