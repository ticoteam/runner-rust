use anyhow::Result;
use runner_rust::{
    continuity::{LostThread, Plan, apply_source, settle},
    state::Store,
};
use rusqlite::Connection;
use serde_json::{Value, json};

fn task(id: &str) -> Value {
    json!({"id":id,"job_id":"job","bot":"ops","lane":"task:sample",
        "task":{"id":"sample"},"conversation":{"id":"room"},
        "message":{"id":id,"body":"request"},
        "config":{"runtime":"codex","model":"sample","session":"task"}})
}

fn open(store: &Store, claim: &Value) -> Result<(Plan, Value)> {
    let mut settings = claim["config"].clone();
    let plan = Plan::open(store, claim, &mut settings, false)?;
    Ok((plan, settings))
}

#[test]
fn first_release_keeps_the_confirmed_thread_and_prompt_state() -> Result<()> {
    for (runtime, parent, why) in [
        ("codex", "", "fresh"),
        ("codex", "parent", "forked"),
        ("claude", "parent", "forked"),
        ("pi", "parent", "fresh"),
        ("antigravity", "parent", "fresh"),
    ] {
        let dir = tempfile::tempdir()?;
        let store = Store(dir.path().to_owned());
        let mut claim = task("first");
        claim["config"]["runtime"] = json!(runtime);
        claim["fresh_session"] = json!(1);
        claim["fork_thread"] = json!(parent);
        let (mut plan, settings) = open(&store, &claim)?;
        assert!(plan.keep && settings["thread_id"].is_null());
        assert_eq!(plan.session(false)["why"], why);
        assert_eq!(
            settings["fork_from"].as_str(),
            (why == "forked").then_some(parent)
        );
        plan.prompt(&claim);
        plan.set_native_goal(Some("revision".into()));
        plan.stage(Some("child"), "completed", &Value::Null)?;
        let mut ordinary = task("followup");
        ordinary["config"]["runtime"] = json!(runtime);
        assert!(open(&store, &ordinary).is_err());
        settle(&store, "first", true)?;
        let (next, settings) = open(&store, &ordinary)?;
        assert_eq!(settings["thread_id"], "child");
        assert_eq!(plan.key, next.key);
        assert_eq!(next.native_goal(), Some("revision"));
    }
    Ok(())
}

#[test]
fn continuation_takes_priority_and_never_starts_a_missing_thread() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut claim = task("first");
    claim["fork_thread"] = json!("parent");
    let (mut plan, _) = open(&store, &claim)?;
    plan.stage(Some("child"), "failed", &json!("usage limit reached"))?;
    settle(&store, "first", true)?;

    claim["id"] = json!("again");
    claim["fresh_session"] = json!(true);
    claim["continue_thread"] = json!("parent");
    assert!(matches!(open(&store, &claim), Err(e) if e.is::<LostThread>()));
    claim["continue_thread"] = json!("child");
    let (next, settings) = open(&store, &claim)?;
    assert_eq!(next.key, plan.key);
    assert_eq!(next.session(false)["kind"], "resumed");
    assert_eq!(settings["thread_id"], "child");
    assert_eq!(settings["require_existing_session"], true);
    assert!(settings["fork_from"].is_null());
    Ok(())
}

#[test]
fn failed_start_rejection_and_clear_leave_no_first_binding() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut claim = task("failed");
    claim["fork_thread"] = json!("../invalid");
    assert!(open(&store, &claim).is_err());
    claim["fork_thread"] = json!("parent");
    let (mut failed, _) = open(&store, &claim)?;
    failed.stage(None, "failed", &json!("session not found"))?;
    settle(&store, "failed", true)?;
    claim["id"] = json!("rejected");
    let (mut rejected, _) = open(&store, &claim)?;
    assert!(rejected.keep);
    rejected.stage(Some("unaccepted"), "completed", &Value::Null)?;
    settle(&store, "rejected", false)?;
    claim["id"] = json!("late");
    let (mut late, _) = open(&store, &claim)?;
    assert!(late.keep);
    late.stage(Some("stale"), "completed", &Value::Null)?;
    let mut clear = task("clear");
    clear["session_epoch"] = json!(1);
    clear["fresh_session"] = json!(true);
    let (mut current, _) = open(&store, &clear)?;
    assert!(current.keep);
    current.stage(Some("current"), "completed", &Value::Null)?;
    settle(&store, "clear", true)?;
    settle(&store, "late", true)?;
    assert_eq!(open(&store, &task("next"))?.1["thread_id"], "current");
    Ok(())
}

#[test]
fn a_release_leaves_an_adoptable_legacy_thread_for_the_next_model() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let db = Connection::open(store.0.join("runner.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE sessions(bot,conversation,runtime,thread);
         CREATE TABLE session_epochs(bot,conversation_id,session,epoch);
         CREATE TABLE session_cursors(thread,message);
         CREATE TABLE session_repo_rules(thread,digest);
         INSERT INTO sessions VALUES('ops','conversation:room','codex','old');",
    )?;
    let mut claim = task("release");
    claim["task"] = Value::Null;
    claim["conversation"]["root_id"] = json!("room");
    claim["fork_thread"] = json!("parent");
    claim["history"] = json!([{"id":"earlier","body":"visible history"}]);
    let (mut release, settings) = open(&store, &claim)?;
    assert!(!release.keep && settings["thread_id"].is_null());
    assert!(release.prompt(&claim).contains("visible history"));
    release.stage(Some("one-off"), "completed", &Value::Null)?;
    settle(&store, "release", true)?;
    claim["id"] = json!("ordinary");
    claim["fork_thread"] = Value::Null;
    claim["config"]["model"] = json!("other");
    assert_eq!(open(&store, &claim)?.1["thread_id"], "old");
    Ok(())
}

#[test]
fn side_sessions_and_source_continuations_ignore_release_flags() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut claim = task("side");
    claim["fork_thread"] = json!("parent");
    claim["config"]["task_model_fallback"] = json!(true);
    let (mut side, settings) = open(&store, &claim)?;
    assert!(settings["fork_from"].is_null() && !side.keep);
    assert_eq!(side.session(false)["why"], "fallback_side");
    side.stage(Some("alternate"), "failed", &json!("usage limit reached"))?;
    settle(&store, "side", true)?;
    claim["id"] = json!("resume");
    claim["fresh_session"] = json!(true);
    claim["source_continuation"] = side.source(Some("alternate")).unwrap();
    apply_source(&mut claim)?;
    let (_, settings) = open(&store, &claim)?;
    assert_eq!(settings["thread_id"], "alternate");
    assert!(settings["fork_from"].is_null());
    assert!(open(&store, &task("main"))?.1["thread_id"].is_null());
    Ok(())
}

#[test]
fn stateless_chats_never_acquire_a_release_binding() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut claim = task("chat");
    claim["task"] = Value::Null;
    claim["fork_thread"] = json!("parent");
    claim["config"]["stateless"] = json!(true);
    let (mut plan, settings) = open(&store, &claim)?;
    assert!(!plan.keep && settings["fork_from"].is_null());
    plan.stage(Some("discard"), "completed", &Value::Null)?;
    settle(&store, "chat", true)?;
    claim["id"] = json!("ordinary");
    claim["fork_thread"] = Value::Null;
    claim["config"]["stateless"] = json!(false);
    assert!(open(&store, &claim)?.1["thread_id"].is_null());
    Ok(())
}
