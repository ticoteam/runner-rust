use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    continuity::{LostThread, Plan, settle},
    state::Store,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

fn claim(id: &str, plan: &str) -> Value {
    let mut row = json!({"id":id,"job_id":"job","bot":"ops","lane":"main",
        "conversation":{"id":"room"},"message":{"id":id,"body":"hello","from_actor":"human:test"},
        "config":{"runtime":"claude","model":"fixture","synthetic_case":"plan-resume"}});
    if !plan.is_empty() {
        row["subscriptions"] = json!([{"runtime":"claude","id":plan,"revision":1}]);
    }
    row
}

fn open(store: &Store, row: &Value) -> Result<(Plan, Value)> {
    let mut settings = row["config"].clone();
    settings["subscription"] = row["subscriptions"][0]["id"].clone();
    settings["source"] = json!("subscription");
    let plan = Plan::open(store, row, &mut settings, false)?;
    Ok((plan, settings))
}

#[test]
fn only_the_thread_moves_between_admitted_plans() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut keys: Vec<String> = Vec::new();
    for (id, payer, revision) in [
        ("seed", "a", 1),
        ("same", "a", 1),
        ("switch", "b", 1),
        ("back", "a", 1),
        ("rotate", "a", 2),
    ] {
        let mut row = claim(id, payer);
        row["subscriptions"][0]["revision"] = json!(revision);
        if id != "seed" {
            row["continue_thread"] = json!("thread");
        }
        let (mut plan, settings) = open(&store, &row)?;
        assert!(plan.keep);
        assert_eq!(settings["subscription"], payer);
        if id != "seed" {
            assert_eq!(settings["thread_id"], "thread");
            assert_eq!(settings["require_existing_session"], true);
            assert_eq!(plan.native_goal(), Some("prior"));
        }
        if id == "same" {
            assert_eq!(keys[0], plan.key);
        } else {
            assert!(!keys.contains(&plan.key));
        }
        assert!(open(&store, &claim("concurrent", "b")).is_err());
        plan.set_native_goal(Some("prior".to_owned()));
        plan.stage(Some("thread"), "completed", &Value::Null)?;
        settle(&store, id, true)?;
        keys.push(plan.key);
    }
    let mut fresh = claim("fresh", "b");
    fresh["fresh_session"] = json!(true);
    let (mut separate, settings) = open(&store, &fresh)?;
    assert!(!separate.keep && settings["thread_id"].is_null());
    separate.stage(Some("other"), "completed", &Value::Null)?;
    settle(&store, "fresh", true)?;
    let (mut rejected, settings) = open(&store, &claim("rejected", "b"))?;
    assert_eq!(settings["thread_id"], "thread");
    rejected.stage(Some("unaccepted"), "completed", &Value::Null)?;
    settle(&store, "rejected", false)?;
    assert_eq!(open(&store, &claim("check", "a"))?.1["thread_id"], "thread");
    Ok(())
}

#[test]
fn unversioned_activation_always_starts_a_cold_claude_code_worker() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut row = claim("seed", "a");
    row["config"]["runtime"] = json!("claude-code");
    row["subscriptions"] = json!([{"runtime":"claude","id":"a","activate":true}]);
    let (mut first, _) = open(&store, &row)?;
    first.stage(Some("thread"), "completed", &Value::Null)?;
    settle(&store, "seed", true)?;
    row["id"] = json!("again");
    let (next, settings) = open(&store, &row)?;
    assert_ne!(first.key, next.key);
    assert_eq!(settings["thread_id"], "thread");
    Ok(())
}

#[test]
fn exact_resume_checks_every_other_boundary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut seed, _) = open(&store, &claim("seed", "a"))?;
    seed.stage(Some("thread"), "completed", &Value::Null)?;
    settle(&store, "seed", true)?;
    for patch in [
        json!({"profile":"elsewhere"}),
        json!({"model":"different"}),
        json!({"harness":"different"}),
        json!({"reasoning_effort":"high"}),
        json!({"synthetic_case":"different"}),
        json!({"stateless":true}),
    ] {
        let mut row = claim("other", "b");
        row["continue_thread"] = json!("thread");
        row["config"]
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(matches!(open(&store, &row), Err(e) if e.is::<LostThread>()));
    }
    for patch in [
        json!({"bot":"other"}),
        json!({"principal":"other"}),
        json!({"lane":"other"}),
        json!({"worktree":"other"}),
        json!({"conversation":{"id":"room","audience_class":"private"}}),
        json!({"task":{"id":"other"}}),
        json!({"subscriptions":[{"runtime":"claude","id":"b","revision":1},
            {"runtime":"codex","id":"extra","revision":1}]}),
        json!({"session_fence":1}),
        json!({}),
    ] {
        let mut row = claim("other", "b");
        row["continue_thread"] = json!("thread");
        row.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(matches!(open(&store, &row), Err(e) if e.is::<LostThread>()));
    }
    Ok(())
}

#[test]
fn other_providers_remain_plan_specific() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    for runtime in ["codex", "pi", "antigravity"] {
        let mut a = claim("first", "a");
        a["config"]["runtime"] = json!(runtime);
        a["subscriptions"][0]["runtime"] = json!(runtime);
        let (mut seed, _) = open(&store, &a)?;
        seed.stage(Some("thread"), "completed", &Value::Null)?;
        settle(&store, "first", true)?;
        a["id"] = json!("second");
        a["subscriptions"][0]["id"] = json!("b");
        a["continue_thread"] = json!("thread");
        assert!(matches!(open(&store, &a), Err(e) if e.is::<LostThread>()));
    }
    Ok(())
}

#[test]
fn adopt_only_the_selected_plans_old_slot_and_its_prompt() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut seed, _) = open(&store, &claim("seed", "a"))?;
    seed.set_native_goal(Some("saved".into()));
    seed.stage(Some("old"), "completed", &Value::Null)?;
    settle(&store, "seed", true)?;
    // Recreate a database from before the common slot was introduced.
    let db = Connection::open(dir.path().join("continuity.sqlite"))?;
    let own: String = db.query_row("SELECT account FROM claude_plans", [], |r| r.get(0))?;
    db.execute_batch("DROP TABLE claude_plans; BEGIN; PRAGMA defer_foreign_keys=ON;")?;
    db.execute("UPDATE bindings SET slot=?1", params![own])?;
    db.execute("UPDATE prompts SET slot=?1", params![own])?;
    db.execute_batch("COMMIT;")?;
    drop(db);
    assert!(open(&store, &claim("other", "b"))?.1["thread_id"].is_null());
    settle(&store, "other", false)?;
    let mut release = claim("fresh", "a");
    release["fresh_session"] = json!(true);
    assert!(!open(&store, &release)?.0.keep);
    let (plan, settings) = open(&store, &claim("adopt", "a"))?;
    assert_eq!(settings["thread_id"], "old");
    assert_eq!(plan.native_goal(), Some("saved"));
    settle(&store, "adopt", false)?;
    assert_eq!(open(&store, &claim("later", "b"))?.1["thread_id"], "old");
    Ok(())
}

#[derive(Default)]
struct Turn {
    claim: Option<Value>,
    offered: bool,
    started: Value,
    result: Value,
}

async fn hub(
    State(state): State<Arc<Mutex<Turn>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut turn = state.lock().unwrap();
    Json(match path.split('/').collect::<Vec<_>>().as_slice() {
        ["runners", "heartbeat"] => {
            turn.offered = body["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!("plan_switch_resume_v1"));
            json!({"turns_at_once":1})
        }
        ["jobs", "claim"] => json!({"attempt":turn.claim.take()}),
        ["attempts", _, "started"] => {
            turn.started = body["thread_id"].clone();
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        ["attempts", _, "complete"] => {
            turn.result = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn managed_claude_resumes_across_plans_but_never_on_the_operator_login() -> Result<()> {
    let root = tempfile::tempdir()?;
    let state = Arc::new(Mutex::new(Turn::default()));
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
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1,
        "integrations":{"fast_capacity_fixture":true,"accounts":{"subscriptions":[
            {"runtime":"claude","id":"a","revision":1,"active":true},
            {"runtime":"claude","id":"b","revision":1,"active":true}
        ]}}})
        .to_string(),
    )?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut original = Value::Null;
    for (id, payer, kind) in [
        ("seed", "a", "new"),
        ("stale", "b", "refused"),
        ("moved", "b", "resumed"),
        ("operator", "", "new"),
        ("return", "a", "resumed"),
        ("clear", "b", "new"),
    ] {
        let mut row = claim(id, payer);
        if id == "clear" {
            row["session_epoch"] = json!(1);
        } else if id == "stale" {
            row["subscriptions"][0]["revision"] = json!(0);
            row["continue_thread"] = original.clone();
        }
        state.lock().unwrap().claim = Some(row);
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
        ensure!(output.status.success(), "managed turn failed at {id}");
        let turn = std::mem::take(&mut *state.lock().unwrap());
        assert!(turn.offered && turn.claim.is_none());
        if id == "stale" {
            assert!(turn.started.is_null());
            assert_eq!(turn.result["outcome"], "interrupted");
            assert_eq!(turn.result["text"], "stale subscription");
            continue;
        }
        assert_eq!(turn.result["outcome"], "completed", "{id}");
        assert_eq!(turn.result["text"], "Synthetic reply");
        assert_eq!(turn.result["session"]["kind"], kind, "{id}");
        assert!(turn.started.is_string());
        if id == "seed" {
            original = turn.started;
        } else {
            assert_eq!(turn.started == original, kind == "resumed", "{id}");
        }
    }
    server.abort();
    Ok(())
}
