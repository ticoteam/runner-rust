use anyhow::Result;
use runner_rust::{
    continuity::{LostThread, Plan, apply_source, may_fallback, prune, settle},
    providers::{Adapter, Effect, choices},
    state::{self, Store},
};
use serde_json::{Value, json};

fn fixture() -> Result<(tempfile::TempDir, Store)> {
    let root = tempfile::tempdir()?;
    let store = Store(root.path().to_owned());
    std::fs::create_dir(store.0.join("pending"))?;
    Ok((root, store))
}

fn turn(id: &str) -> Value {
    json!({"id":id,"job_id":"job","bot":"ops","lane":"main",
        "config":{"runtime":"codex","model":"sample","session":"task"},
        "message":{"id":id,"body":"next request"},"conversation":{"id":"room"}})
}

fn open(store: &Store, a: &Value) -> Result<(Plan, Value)> {
    let mut settings = a["config"].clone();
    let plan = Plan::open(store, a, &mut settings, false)?;
    Ok((plan, settings))
}

fn complete(store: &Store, a: &Value, thread: &str) -> Result<String> {
    let (mut plan, _) = open(store, a)?;
    plan.stage(Some(thread), "completed", &Value::Null)?;
    settle(store, a["id"].as_str().unwrap(), true)?;
    Ok(plan.key)
}

#[test]
fn only_acknowledged_threads_survive_restart_and_lease_loss() -> Result<()> {
    let (_dir, store) = fixture()?;
    let original = complete(&store, &turn("first"), "saved")?;
    let (mut pending, cfg) = open(&store, &turn("pending"))?;
    assert_eq!(cfg["thread_id"], "saved");
    assert_eq!(original, pending.key);
    pending.stage(Some("replacement"), "completed", &Value::Null)?;
    state::write(&store.pending("pending")?, &json!({"outcome":"completed"}))?;
    prune(&store)?;
    assert!(open(&store, &turn("conflict")).is_err());
    settle(&store, "pending", true)?;
    settle(&store, "pending", true)?;
    let (mut abandoned, cfg) = open(&store, &turn("abandoned"))?;
    assert_eq!(cfg["thread_id"], "replacement");
    abandoned.stage(Some("abandoned"), "completed", &Value::Null)?;
    prune(&store)?;
    let (mut lost, cfg) = open(&store, &turn("lost"))?;
    assert_eq!(cfg["thread_id"], "replacement");
    lost.stage(Some("lost"), "completed", &Value::Null)?;
    settle(&store, "lost", false)?;
    let (next, cfg) = open(&store, &turn("last"))?;
    assert_eq!(cfg["thread_id"], "replacement");
    assert!(next.prompt(&turn("last")).contains("interrupted"));
    Ok(())
}

#[test]
fn fresh_and_forked_turns_leave_the_original_binding_alone() -> Result<()> {
    let (_dir, store) = fixture()?;
    let key = complete(&store, &turn("first"), "parent")?;
    let mut fresh = turn("fresh");
    fresh["fresh_session"] = json!(true);
    fresh["config"]["thread_id"] = json!("untrusted");
    let (mut once, settings) = open(&store, &fresh)?;
    assert_eq!(once.session(false)["why"], "fresh");
    assert!(!once.keep && settings["thread_id"].is_null());
    once.stage(Some("one-off"), "completed", &Value::Null)?;
    settle(&store, "fresh", true)?;
    let mut fork = turn("fork");
    fork["fork_thread"] = json!("parent");
    let (plan, settings) = open(&store, &fork)?;
    assert_eq!(plan.session(false)["why"], "forked");
    assert_ne!(plan.key, key);
    let mut adapter = Adapter::new("codex", settings)?;
    adapter.begin("new request");
    let frames = adapter.receive(json!({"id":1,"result":{}}));
    assert!(frames.iter().any(|e| matches!(e, Effect::Write(v)
        if v["method"] == "thread/fork" && v["params"]["threadId"] == "parent")));
    let frames = adapter.receive(json!({"id":2,"result":{"thread":{"id":"child"}}}));
    assert!(frames.iter().any(|e| matches!(e, Effect::Write(v)
        if v["method"] == "turn/start" && v["params"]["threadId"] == "child")));
    fork["config"]["runtime"] = json!("claude");
    let (_, settings) = open(&store, &fork)?;
    let args = Adapter::new("claude", settings)?.args();
    assert!(
        args.windows(3)
            .any(|w| w == ["--resume", "parent", "--fork-session"])
    );
    fork["fork_thread"] = json!("../other");
    assert!(open(&store, &fork).is_err());
    let (original, settings) = open(&store, &turn("back"))?;
    assert_eq!(original.key, key);
    assert_eq!(settings["thread_id"], "parent");
    Ok(())
}

#[test]
fn clears_fence_late_completion_and_do_not_erase_another_task() -> Result<()> {
    let (_dir, store) = fixture()?;
    let mut task = turn("task");
    task["task"] = json!({"id":"a"});
    complete(&store, &task, "task-thread")?;
    let (mut late, _) = open(&store, &turn("late"))?;
    late.stage(Some("old"), "completed", &Value::Null)?;
    let mut clear = turn("clear");
    clear["session_epoch"] = json!(1);
    let key = complete(&store, &clear, "new")?;
    settle(&store, "late", true)?;
    let (current, cfg) = open(&store, &turn("again"))?;
    assert_eq!(cfg["thread_id"], "new");
    assert_eq!(current.key, key);
    let mut moved = turn("moved");
    moved["session_fence"] = json!(3);
    moved["moved_history"] = json!([
        {"id":"prior","body":"just before move"},
        {"id":"moved","body":"already current"},
        {"id":"private","body":"invisible move","audience_limited":true},
        {"id":"after","body":"just after move"}
    ]);
    let (replacement, cfg) = open(&store, &moved)?;
    assert!(cfg["thread_id"].is_null());
    assert_eq!(replacement.session(false)["why"], "not_found");
    let replay = replacement.prompt(&moved);
    assert!(replay.contains("just before move"));
    assert!(replay.contains("just after move"));
    assert!(!replay.contains("already current"));
    assert!(!replay.contains("invisible move"));
    task["id"] = json!("task-again");
    assert_eq!(open(&store, &task)?.1["thread_id"], "task-thread");
    Ok(())
}

#[test]
fn native_threads_preserve_audience_and_limit_replay_to_visible_history() -> Result<()> {
    let (_dir, store) = fixture()?;
    let mut a = turn("current");
    a["conversation"]["root_id"] = json!("root");
    a["history"] = json!([
        {"id":"1","body":"first line"},
        {"id":"2","body":"narrow audience","audience_limited":true},
        {"id":"current","body":"duplicate"},
        {"id":"4","body":"too late"}
    ]);
    let (mut plan, _) = open(&store, &a)?;
    let prompt = plan.prompt(&a);
    assert!(prompt.contains("first line") && prompt.contains("next request"));
    for blocked in ["narrow audience", "duplicate", "too late"] {
        assert!(!prompt.contains(blocked));
    }
    plan.stage(Some("public"), "completed", &Value::Null)?;
    settle(&store, "current", true)?;
    a["conversation"]["id"] = json!("child");
    a["id"] = json!("next");
    assert_eq!(open(&store, &a)?.1["thread_id"], "public");
    a["conversation"]["audience_class"] = json!("private");
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    a["bot"] = json!("assistant");
    a["conversation"]["scope"] = json!("personal");
    assert!(!open(&store, &a)?.0.prompt(&a).contains("first line"));
    Ok(())
}

#[test]
fn stateless_tasks_keep_only_their_own_sessions() -> Result<()> {
    let (_dir, store) = fixture()?;
    let mut a = turn("a");
    a["config"]["stateless"] = json!(true);
    a["config"]["session"] = json!("bot");
    assert!(!open(&store, &a)?.0.keep);
    a["task"] = json!({"id":"task-one"});
    complete(&store, &a, "one")?;
    a["task"]["id"] = json!("task-two");
    a["id"] = json!("b");
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    a["task"]["session_task_id"] = json!("task-one");
    assert_eq!(open(&store, &a)?.1["thread_id"], "one");
    a["lane"] = json!("entity:sample");
    assert!(!open(&store, &a)?.0.keep);
    a["lane"] = json!("main");
    a["make_page"] = json!({"task":{}});
    assert!(!open(&store, &a)?.0.keep);
    Ok(())
}

#[test]
fn side_models_resume_separately_and_a_clear_drops_them_together() -> Result<()> {
    let (_dir, store) = fixture()?;
    let mut a = turn("first");
    a["task"] = json!({"id":"task"});
    complete(&store, &a, "primary")?;
    a["id"] = json!("side");
    a["config"]["task_model_fallback"] = json!(true);
    let (mut side, cfg) = open(&store, &a)?;
    assert!(cfg["thread_id"].is_null());
    assert_eq!(side.session(false)["why"], "fallback_side");
    side.stage(Some("alternate"), "completed", &Value::Null)?;
    settle(&store, "side", true)?;
    a["id"] = json!("again");
    assert_eq!(open(&store, &a)?.1["thread_id"], "alternate");
    settle(&store, "again", false)?;
    a["config"]["task_model_fallback"] = json!(false);
    a["id"] = json!("return");
    a["message"]["id"] = json!("return");
    a["history"] = json!([
        {"id":"first","body":"before cursor"},
        {"id":"mid","from_actor":"bot:ops","refs":{"run":"side"},"body":"the other reply"}
    ]);
    let (back, cfg) = open(&store, &a)?;
    assert_eq!(cfg["thread_id"], "primary");
    let prompt = back.prompt(&a);
    assert!(prompt.contains("the other reply") && prompt.contains("separate fallback"));
    assert!(!prompt.contains("before cursor"));
    a["session_fence"] = json!(5);
    a["id"] = json!("clear");
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    a["config"]["task_model_fallback"] = json!(true);
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    Ok(())
}

#[test]
fn source_resumes_only_the_recorded_job_account_and_epoch() -> Result<()> {
    let (_dir, store) = fixture()?;
    let mut a = turn("side");
    a["session_epoch"] = json!(2);
    a["config"]["fallback"] = json!({"runtime":"pi","model":"backup"});
    let mut settings = choices(&a["config"]).pop().unwrap();
    let mut side = Plan::open(&store, &a, &mut settings, true)?;
    side.stage(Some("confirmed"), "failed", &json!("usage limit reached"))?;
    settle(&store, "side", true)?;
    assert!(side.source(None).is_none());
    a["source_continuation"] = side.source(Some("confirmed")).unwrap();
    a["id"] = json!("resume");
    a["config"]["primary_held"] = json!(true);
    apply_source(&mut a)?;
    assert_eq!(choices(&a["config"]).len(), 1);
    assert_eq!(a["config"]["runtime"], "pi");
    assert!(a["config"]["primary_held"].is_null());
    for field in ["job_id", "continue_thread"] {
        let mut other = a.clone();
        other[field] = json!("different");
        assert!(matches!(open(&store, &other), Err(e) if e.is::<LostThread>()));
    }
    let mut other = a.clone();
    other["config"]["profile"] = json!("different");
    assert!(matches!(open(&store, &other), Err(e) if e.is::<LostThread>()));
    let (_, settings) = open(&store, &a)?;
    assert_eq!(settings["thread_id"], "confirmed");
    assert_eq!(settings["require_existing_session"], true);
    settle(&store, "resume", false)?;
    a["session_epoch"] = json!(3);
    assert!(matches!(open(&store, &a), Err(e) if e.is::<LostThread>()));
    Ok(())
}

#[test]
fn transcript_refusal_invalidates_a_thread_without_moving_its_cursor() -> Result<()> {
    let (_dir, store) = fixture()?;
    let key = complete(&store, &turn("first"), "old")?;
    let (mut failed, _) = open(&store, &turn("failed"))?;
    failed.stage(Some("old"), "failed", &json!("invalid_encrypted_content"))?;
    settle(&store, "failed", true)?;
    let mut a = turn("resume");
    a["continue_thread"] = json!("old");
    assert!(matches!(open(&store, &a), Err(e) if e.is::<LostThread>()));
    let mut replacement = turn("next");
    replacement["history"] = json!([
        {"id":"first","body":"done"},{"id":"failed","body":"needs review"}
    ]);
    let (plan, cfg) = open(&store, &replacement)?;
    assert_ne!(plan.key, key);
    assert_eq!(plan.session(false)["why"], "resume_failed");
    assert!(cfg["thread_id"].is_null());
    assert!(plan.prompt(&replacement).contains("needs review"));
    replacement["message"]["body"] = json!("/compact");
    assert_eq!(plan.prompt(&replacement), "/compact");
    Ok(())
}

#[test]
fn fallback_requires_a_limit_before_any_observed_action() {
    let mut a = turn("first");
    assert!(may_fallback(&a, true, false, false));
    assert!(!may_fallback(&a, true, true, false));
    assert!(!may_fallback(&a, true, false, true));
    assert!(!may_fallback(&a, false, false, false));
    a["continue_thread"] = json!("exact");
    assert!(!may_fallback(&a, true, false, false));
    a["source_continuation"] = json!({"thread_id":"other"});
    assert!(apply_source(&mut a).is_err());
}

#[test]
fn a_crash_before_saving_completion_does_not_advance_the_cursor() -> Result<()> {
    let (_dir, store) = fixture()?;
    complete(&store, &turn("first"), "original")?;
    let (mut running, _) = open(&store, &turn("running"))?;
    state::write(
        &store.pending("running")?,
        &json!({
            "outcome":"interrupted","text":"","error":"runner restarted during turn"
        }),
    )?;
    running.stage(Some("premature"), "completed", &Value::Null)?;
    prune(&store)?;
    settle(&store, "running", true)?;
    let mut next = turn("third");
    next["history"] = json!([
        {"id":"first","body":"first prompt"},
        {"id":"running","body":"may have run"}
    ]);
    let (plan, cfg) = open(&store, &next)?;
    assert_eq!(cfg["thread_id"], "original");
    let prompt = plan.prompt(&next);
    assert!(prompt.contains("interrupted") && prompt.contains("may have run"));
    assert!(!prompt.contains("first prompt"));
    Ok(())
}

#[test]
fn replacement_tells_the_task_about_its_new_session_before_the_final_header() -> Result<()> {
    let (_root, store) = fixture()?;
    let mut row = turn("old");
    row["task"] = json!({"id":"card","checkpoint":"Prior work"});
    complete(&store, &row, "prior")?;
    row["id"] = json!("replacement");
    row["session_fence"] = json!(1);
    row["run_header"] = json!("Current fixture header");
    row["pipeline_notes"] = json!({"stage":"Check the draft"});
    let (plan, _) = open(&store, &row)?;
    let prompt = plan.prompt(&row);
    let before = prompt
        .strip_suffix("\n\nCurrent fixture header")
        .expect("header must be last");
    assert!(before.contains("New session. The prior transcript is unavailable here."));
    assert!(before.contains("Check the draft"));
    assert_eq!(plan.notes(), Some(json!({"stage":"given"})));
    Ok(())
}
