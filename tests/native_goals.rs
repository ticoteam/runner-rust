use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    continuity::{Plan, settle},
    hub::Hub,
    providers::{Adapter, Effect, native_goals::native_objective},
    state::Store,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

fn task() -> Value {
    json!({
        "id":"demo","bot":"guide","conversation":{"id":"sample"},
        "message":{"id":"input","body":"Write the summary"},
        "config":{"runtime":"codex","model":"synthetic","session":"task"},
        "task":{"id":"report","goal":{"goal_id":"g","objective":"Complete the report"}},
        "chat_goal":{"id":"g","updated_at":"one","status":"active","objective":"Complete the report"}
    })
}

fn writes(batch: &[Effect]) -> Vec<&Value> {
    batch
        .iter()
        .filter_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn first(batch: &[Effect]) -> &Value {
    let frames = writes(batch);
    assert_eq!(frames.len(), 1);
    frames[0]
}

fn row<'a>(batch: &'a [Effect], kind: &str) -> &'a Value {
    batch
        .iter()
        .find_map(|effect| match effect {
            Effect::Event(frame) if frame["kind"] == kind => Some(frame),
            _ => None,
        })
        .expect("missing event")
}

// This listener only handles revision lookups. A different method or path
// fails, so a control cannot accidentally pass by using the claim as truth.
async fn latest() -> Result<Hub> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let router = Router::new().route(
        "/api/v2/attempts/demo/goal",
        get(|| async { Json(json!({"goal":task()["chat_goal"]})) }),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Ok(hub)
}

fn codex(settings: Value, prompt: &str, thread: &str) -> Result<(Adapter, Vec<Effect>)> {
    let mut adapter = Adapter::new("codex", settings)?;
    let init = adapter.begin(prompt);
    let open = adapter.receive(json!({"id":first(&init)["id"],"result":{}}));
    let frame = writes(&open).last().copied().unwrap();
    let batch = adapter.receive(json!({"id":frame["id"],"result":{"thread":{"id":thread}}}));
    Ok((adapter, batch))
}

#[tokio::test]
async fn receipt_needs_both_the_native_turn_and_hub_acceptance() -> Result<()> {
    let hub = latest().await?;
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().into());
    let mut attempt = task();
    for (id, revision, pending, accepted) in [
        ("lost", "one", true, false),
        ("retry", "one", true, true),
        ("held", "one", false, true),
        ("again", "one", false, true),
        ("update", "two", true, true),
    ] {
        attempt["id"] = json!(id);
        attempt["chat_goal"]["updated_at"] = json!(revision);
        let mut settings = attempt["config"].clone();
        let mut plan = Plan::open(&store, &attempt, &mut settings, false)?;
        let prompt = plan.prompt(&attempt);
        let (mut adapter, batch) = codex(settings, &prompt, "thread")?;
        let batch = adapter
            .sync_goal(&hub, &attempt, plan.native_goal(), batch)
            .await;
        let start = if pending {
            let set = first(&batch);
            assert_eq!(set["method"], "thread/goal/set");
            assert_eq!(set["params"]["threadId"], "thread");
            assert_eq!(set["params"]["status"], "active");
            assert_eq!(
                set["params"]["objective"],
                native_objective("Complete the report")
            );
            assert!(adapter.goal_revision().is_none());
            adapter.receive(json!({"id":set["id"],"result":{}}))
        } else {
            batch
        };
        assert_eq!(first(&start)["method"], "turn/start");
        assert_eq!(first(&start)["params"]["input"][0]["text"], prompt);
        adapter.receive(json!({"id":first(&start)["id"],"result":{"turn":{"id":"turn"}}}));
        adapter.receive(
            json!({"method":"turn/started","params":{"threadId":"thread","turn":{"id":"turn"}}}),
        );
        adapter.receive(json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}}));
        let receipt = adapter.goal_revision().unwrap();
        assert!(!receipt.contains("Complete the report"));
        if id == "retry" {
            let follow = adapter.begin_followup("Additional input");
            assert_eq!(first(&follow)["method"], "turn/start");
            adapter.receive(json!({"id":first(&follow)["id"],"result":{"turn":{"id":"next"}}}));
            let event = adapter.receive(json!({"method":"thread/goal/updated",
                "params":{"threadId":"thread","goal":{"status":"active"}}}));
            assert_eq!(row(&event, "goal")["revision"], "one");
            adapter.receive(json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"next","status":"completed"}}}));
            assert_eq!(adapter.goal_revision().as_ref(), Some(&receipt));
        }
        plan.set_native_goal(Some(receipt));
        plan.stage(adapter.thread_id(), "completed", &Value::Null)?;
        settle(&store, id, accepted)?;
    }
    let mut settings = attempt["config"].clone();
    attempt["id"] = json!("replacement");
    let plan = Plan::open(&store, &attempt, &mut settings, false)?;
    let (mut adapter, batch) = codex(settings, &plan.prompt(&attempt), "different")?;
    let batch = adapter
        .sync_goal(&hub, &attempt, plan.native_goal(), batch)
        .await;
    assert_eq!(first(&batch)["method"], "thread/goal/set");
    Ok(())
}

#[tokio::test]
async fn refused_task_set_keeps_the_prompt_but_never_retries_policy_failure() -> Result<()> {
    let hub = latest().await?;
    for (message, recover) in [
        ("Unknown method", true),
        (
            "invalid value for `sandbox_mode`: `Example` is not in the allowed set []",
            false,
        ),
    ] {
        let (mut adapter, batch) = codex(json!({}), "Task and objective", "thread")?;
        let batch = adapter.sync_goal(&hub, &task(), None, batch).await;
        let id = &first(&batch)["id"];
        let refusal = json!({"id":id,"error":{"message":message}});
        let out = adapter.receive(refusal.clone());
        if recover {
            assert_eq!(first(&out)["method"], "turn/start");
            assert_eq!(
                first(&out)["params"]["input"][0]["text"],
                "Task and objective"
            );
            adapter.receive(json!({"id":first(&out)["id"],"result":{"turn":{"id":"turn"}}}));
            adapter.receive(json!({"method":"turn/started","params":{"threadId":"thread","turn":{"id":"turn"}}}));
            adapter.receive(json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}}));
            let held = adapter.goal_revision();
            assert!(held.is_none());
            let batch = adapter.begin("Same task");
            let retry = adapter
                .sync_goal(&hub, &task(), held.as_deref(), batch)
                .await;
            assert_eq!(first(&retry)["method"], "thread/goal/set");
        } else {
            assert!(writes(&out).is_empty());
            assert_eq!(row(&out, "turn_failed")["error"], message);
        }
        assert!(adapter.receive(refusal).is_empty());
        assert!(adapter.goal_revision().is_none());
    }
    Ok(())
}

fn control(action: &str) -> Value {
    let mut attempt = task();
    attempt["message"]["refs"] = json!({"goal_action":action,"goal_id":"g",
        "goal_revision":"one","goal_objective":"Complete the report"});
    attempt
}

#[tokio::test]
async fn late_goal_responses_cannot_start_work_after_interrupt() -> Result<()> {
    let hub = latest().await?;
    for (attempt, reject) in [(task(), false), (control("pause"), true)] {
        let (mut adapter, batch) = codex(json!({}), "Input", "thread")?;
        let batch = adapter.sync_goal(&hub, &attempt, None, batch).await;
        let request = first(&batch);
        assert_eq!(request["method"], "thread/goal/set");
        assert!(adapter.interrupt().contains(&Effect::Close));
        let response = if reject {
            json!({"id":request["id"],"error":{"message":"unsupported"}})
        } else {
            json!({"id":request["id"],"result":{}})
        };
        assert!(writes(&adapter.receive(response)).is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn stale_and_unreadable_controls_write_nothing() -> Result<()> {
    let hub = latest().await?;
    for key in ["goal_id", "goal_revision", "lookup_failed", "malformed"] {
        let mut attempt = control("pause");
        let expected = if key == "lookup_failed" {
            attempt["id"] = json!("missing");
            "turn_failed"
        } else if key == "malformed" {
            attempt["message"]["refs"]["goal_action"] = json!({"unknown":true});
            "turn_failed"
        } else {
            attempt["message"]["refs"][key] = json!("older");
            "turn_completed"
        };
        let (mut adapter, batch) = codex(json!({}), "/goal pause", "thread")?;
        let events = adapter.sync_goal(&hub, &attempt, None, batch).await;
        assert!(writes(&events).is_empty());
        assert!(!adapter.active());
        row(&events, expected);
    }
    Ok(())
}

#[tokio::test]
async fn controls_use_revision_checked_input_and_pause_can_clear() -> Result<()> {
    let hub = latest().await?;
    let (mut adapter, batch) = codex(json!({}), "Ignored body", "thread")?;
    let batch = adapter
        .sync_goal(&hub, &control("pause"), None, batch)
        .await;
    assert_eq!(
        first(&batch)["params"],
        json!({"threadId":"thread","status":"paused"})
    );
    let clear =
        adapter.receive(json!({"id":first(&batch)["id"],"error":{"message":"unsupported"}}));
    assert_eq!(first(&clear)["method"], "thread/goal/clear");
    let end = adapter.receive(json!({"id":first(&clear)["id"],"result":{}}));
    assert!(writes(&end).is_empty());
    assert_eq!(row(&end, "turn_completed")["status"], "completed");

    let (mut adapter, batch) = codex(json!({}), "/goal clear", "thread")?;
    let batch = adapter
        .sync_goal(&hub, &control("resume"), None, batch)
        .await;
    assert_eq!(first(&batch)["method"], "thread/goal/set");
    let start = adapter.receive(json!({"id":first(&batch)["id"],"result":{}}));
    assert_eq!(
        first(&start)["params"]["input"][0]["text"],
        native_objective("Complete the report")
    );

    let mut claude = Adapter::new("claude", json!({}))?;
    let batch = claude.begin("Ignored body");
    let batch = claude.sync_goal(&hub, &control("pause"), None, batch).await;
    assert_eq!(
        first(&batch)["message"]["content"][0]["text"],
        "/goal clear"
    );
    Ok(())
}

#[tokio::test]
async fn claude_carries_prompt_and_scopes_judgments_to_the_main_turn() -> Result<()> {
    let hub = latest().await?;
    let mut adapter = Adapter::new("claude-code", json!({}))?;
    let batch = adapter.begin("Task prompt");
    let batch = adapter.sync_goal(&hub, &task(), None, batch).await;
    let frames = writes(&batch);
    assert_eq!(frames.len(), 2);
    let objective = native_objective("Complete the report");
    assert_eq!(
        frames[0]["message"]["content"][0]["text"],
        format!("/goal {objective}")
    );
    assert_eq!(frames[1]["message"]["content"][0]["text"], "Task prompt");
    assert!(frames[1].get("priority").is_none());
    assert_ne!(frames[0]["uuid"], frames[1]["uuid"]);
    let mut line = json!({"type":"attachment","uuid":"record","parent_tool_use_id":"child",
        "attachment":{"type":"goal_status","condition":objective,"reason":"Keep going"}});
    assert!(adapter.receive(line.clone()).is_empty());
    line["parent_tool_use_id"] = Value::Null;
    line["isSidechain"] = json!(true);
    assert!(adapter.receive(line.clone()).is_empty());
    line["isSidechain"] = json!(false);
    let out = adapter.receive(line.clone());
    let event = row(&out, "goal");
    assert_eq!(event["status"], "active");
    assert_eq!(event["goal_id"], "g");
    assert_eq!(event["revision"], "one");
    assert_eq!(event["objective"], "Complete the report");
    assert!(event.get("record").is_none() && event.get("tried").is_none());
    assert!(adapter.receive(line).is_empty());
    adapter.receive(
        json!({"type":"assistant","message":{"id":"reply","content":[
        {"type":"text","text":"Waiting on: **approval**"}]}}),
    );
    let out = adapter.receive(json!({"type":"goal_status","met":true,"reason":"met"}));
    assert_eq!(row(&out, "goal")["status"], "paused");
    assert_eq!(row(&out, "goal")["note"], "Waiting on: approval");
    Ok(())
}

#[tokio::test]
async fn codex_distinguishes_waiting_limits_and_clear() -> Result<()> {
    let hub = latest().await?;
    let (mut adapter, batch) = codex(json!({}), "Task prompt", "thread")?;
    adapter.sync_goal(&hub, &task(), None, batch).await;
    let update = |thread: &str, status: &str| json!({"method":"thread/goal/updated","params":{"threadId":thread,"goal":{"status":status}}});
    assert!(adapter.receive(update("other", "active")).is_empty());
    assert!(adapter.receive(update("thread", "unknown")).is_empty());
    for (status, expected) in [
        ("complete", "met"),
        ("blocked", "paused"),
        ("usageLimited", "stopped"),
        ("budget_limited", "stopped"),
    ] {
        let out = adapter.receive(update("thread", status));
        let event = row(&out, "goal");
        assert_eq!(event["status"], expected);
        assert_eq!(event["revision"], "one");
        if expected == "stopped" {
            assert_eq!(event["note"], status);
        }
    }
    adapter.receive(json!({"method":"item/completed","params":{"threadId":"thread",
        "item":{"type":"agentMessage","id":"answer","phase":"final_answer","text":"Waiting on: review"}}}));
    let out = adapter.receive(update("thread", "completed"));
    assert_eq!(row(&out, "goal")["status"], "paused");
    assert_eq!(row(&out, "goal")["note"], "Waiting on: review");
    let out =
        adapter.receive(json!({"method":"thread/goal/cleared","params":{"threadId":"thread"}}));
    assert_eq!(row(&out, "goal")["status"], "cleared");
    Ok(())
}

#[tokio::test]
async fn only_supported_matching_active_tasks_start_natively() -> Result<()> {
    let hub = latest().await?;
    for reason in ["pi", "paused", "unrelated", "command"] {
        let mut attempt = task();
        let runtime = if reason == "pi" { "pi" } else { "claude" };
        match reason {
            "paused" => attempt["chat_goal"]["status"] = json!("paused"),
            "unrelated" => attempt["task"]["goal"]["goal_id"] = json!("elsewhere"),
            "command" => attempt["message"]["refs"]["command"] = json!("brief"),
            _ => {}
        }
        let mut adapter = Adapter::new(runtime, json!({}))?;
        let batch = adapter.begin("Plain prompt");
        let expected = writes(&batch).into_iter().cloned().collect::<Vec<_>>();
        let batch = adapter.sync_goal(&hub, &attempt, None, batch).await;
        assert_eq!(writes(&batch), expected.iter().collect::<Vec<_>>());
    }
    Ok(())
}

#[test]
fn objective_suffix_fits_by_character_count() {
    let remaining = 4000 - native_objective("").chars().count();
    let exact = "語".repeat(remaining);
    assert_eq!(native_objective(&exact).chars().count(), 4000);
    let longer = format!("{exact}x");
    assert_eq!(native_objective(&longer), longer);
}

#[derive(Default)]
struct Script {
    claim: Option<Value>,
    started: bool,
    rows: Vec<Value>,
    complete: Value,
    lookups: usize,
}

type Shared = Arc<Mutex<Script>>;

async fn post_fixture(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut script = shared.lock().unwrap();
    Json(match path.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":script.claim.take()}),
        _ if path.ends_with("/start-place") => json!({"reserved":true}),
        _ if path.ends_with("/started") => {
            script.started = true;
            json!({"started":true})
        }
        _ if path.ends_with("/events") => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], script.rows.len() + 1);
                script.rows.push(row.clone());
            }
            json!({"ack_seq":script.rows.len()})
        }
        _ if path.ends_with("/complete") => {
            assert_eq!(body["last_seq"], script.rows.len());
            script.complete = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn executable_uploads_once_and_checks_controls_after_start() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
    )?;
    let shared = Shared::default();
    let app = Router::new()
        .route("/api/v2/{*path}", post(post_fixture))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .route(
            "/api/v2/attempts/stale/goal",
            get(|State(shared): State<Shared>| async move {
                let mut script = shared.lock().unwrap();
                assert!(script.started);
                script.lookups += 1;
                Json(json!({"goal":{"id":"g","updated_at":"replacement"}}))
            }),
        )
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for id in ["declined", "retry", "held", "stale", "claude"] {
        let mut claim = if id == "stale" {
            control("pause")
        } else {
            task()
        };
        claim["id"] = json!(id);
        claim["message"]["id"] = json!(id);
        claim["message"]["from_actor"] = json!("human:test");
        claim["lane"] = json!("main");
        claim["lease_seconds"] = json!(60);
        if id == "declined" {
            claim["config"]["synthetic_case"] = json!("goal-refused");
        } else if id == "claude" {
            claim["config"]["runtime"] = json!("claude");
            claim["config"]["synthetic_case"] = json!("goal-task");
        }
        *shared.lock().unwrap() = Script {
            claim: Some(claim),
            ..Default::default()
        };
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
        assert!(output.status.success(), "{id}");
        let script = std::mem::take(&mut *shared.lock().unwrap());
        assert_eq!(script.complete["outcome"], "completed", "{id}");
        assert_eq!(script.lookups, usize::from(id == "stale"));
        assert_eq!(
            script.complete["text"],
            if id == "stale" { "" } else { "Synthetic reply" }
        );
        let goals = script
            .rows
            .iter()
            .filter(|r| r["kind"] == "goal")
            .collect::<Vec<_>>();
        assert_eq!(
            goals.len(),
            usize::from(matches!(id, "retry" | "claude")),
            "{id}"
        );
        if let Some(goal) = goals.first() {
            let payload = &goal["payload"];
            assert_eq!(payload["goal_id"], "g");
            assert_eq!(payload["revision"], "one");
            assert_eq!(payload["objective"], "Complete the report");
            assert_eq!(payload["status"], "active");
        }
    }
    server.abort();
    Ok(())
}
