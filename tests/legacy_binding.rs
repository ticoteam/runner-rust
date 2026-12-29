use anyhow::Result;
use runner_rust::{
    continuity::{LostThread, Plan, settle},
    state::Store,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

fn fixture() -> Result<(tempfile::TempDir, Store, Connection)> {
    let root = tempfile::tempdir()?;
    let store = Store(root.path().to_owned());
    let db = Connection::open(store.0.join("runner.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE sessions(bot,conversation,runtime,thread,PRIMARY KEY(bot,conversation,runtime));
         CREATE TABLE session_epochs(bot,conversation_id,session,epoch,
            PRIMARY KEY(bot,conversation_id,session));
         CREATE TABLE session_cursors(thread PRIMARY KEY,message);
         CREATE TABLE session_repo_rules(thread PRIMARY KEY,digest);
         INSERT INTO sessions VALUES('ops','conversation:room','codex','old');
         INSERT INTO sessions VALUES('ops','conversation:room','pi','other');
         INSERT INTO sessions VALUES('other','conversation:room','codex','someone-else');
         INSERT INTO session_cursors VALUES('old','seen');
         INSERT INTO session_repo_rules VALUES('interrupted:old','1'),('side:old','1');",
    )?;
    Ok((root, store, db))
}

fn turn(id: &str) -> Value {
    json!({"id":id,"bot":"ops","lane":"main","message":{"id":id,"body":"hello"},
        "conversation":{"id":"child","root_id":"room","audience_class":"public"},
        "config":{"runtime":"codex","model":"sample","session":"task",
            "source":"synthetic","profile":""}})
}

fn open(store: &Store, a: &Value) -> Result<(Plan, Value)> {
    let mut settings = a["config"].clone();
    let plan = Plan::open(store, a, &mut settings, false)?;
    Ok((plan, settings))
}

#[test]
fn native_root_adopts_cursor_and_warnings_once_without_editing_shared_rows() -> Result<()> {
    let (_dir, store, db) = fixture()?;
    let mut a = turn("first");
    a["history"] = json!([
        {"id":"seen","body":"old content"},
        {"id":"between","body":"recent content"}
    ]);
    a["continue_thread"] = json!("old");
    let (mut plan, settings) = open(&store, &a)?;
    assert_eq!(settings["thread_id"], "old");
    assert_eq!(settings["require_existing_session"], true);
    let prompt = plan.prompt(&a);
    assert!(prompt.contains("recent content") && !prompt.contains("old content"));
    assert!(prompt.contains("interrupted") && prompt.contains("separate fallback"));
    plan.stage(Some("replacement"), "completed", &Value::Null)?;
    settle(&store, "first", true)?;
    let (mut next, settings) = open(&store, &turn("next"))?;
    assert_eq!(settings["thread_id"], "replacement");
    next.stage(Some("replacement"), "completed", &Value::Null)?;
    settle(&store, "next", true)?;
    let mut other = turn("other");
    other["config"]["model"] = json!("different");
    let (mut switched, settings) = open(&store, &other)?;
    assert_eq!(settings["thread_id"], "replacement");
    switched.stage(Some("replacement"), "completed", &Value::Null)?;
    settle(&store, "other", true)?;
    other["id"] = json!("different-profile");
    other["config"]["profile"] = json!("other");
    assert!(open(&store, &other)?.1["thread_id"].is_null());
    other["id"] = json!("private");
    other["config"]["profile"] = json!("");
    other["conversation"]["audience_class"] = json!("private");
    assert!(open(&store, &other)?.1["thread_id"].is_null());
    let saved: String = db.query_row(
        "SELECT thread FROM sessions WHERE bot='ops' AND runtime='codex'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(saved, "old");
    Ok(())
}

#[test]
fn exact_keys_win_and_shared_public_does_not_inherit_bot() -> Result<()> {
    let (_dir, store, db) = fixture()?;
    db.execute_batch(
        "INSERT INTO sessions VALUES('ops','root:room:public','codex','native');
         INSERT INTO sessions VALUES('ops','bot','codex','home');
         INSERT INTO sessions VALUES('ops','task:parent','codex','task-thread');",
    )?;
    assert_eq!(open(&store, &turn("native"))?.1["thread_id"], "native");
    let mut a = turn("public");
    a["config"]["session"] = json!("bot");
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    a["conversation"] = json!({"id":"home"});
    assert_eq!(open(&store, &a)?.1["thread_id"], "home");
    a["task"] = json!({"id":"sub","session_task_id":"parent","private":true});
    assert_eq!(open(&store, &a)?.1["thread_id"], "task-thread");
    Ok(())
}

#[test]
fn matching_epoch_resumes_but_clear_closes_every_runtime_even_on_lease_loss() -> Result<()> {
    let (_dir, store, db) = fixture()?;
    db.execute(
        "INSERT INTO session_epochs VALUES('ops','room','conversation:room',4)",
        [],
    )?;
    let mut a = turn("first");
    a["session_epoch"] = json!(4);
    let (mut prior, settings) = open(&store, &a)?;
    assert_eq!(settings["thread_id"], "old");
    prior.stage(Some("late"), "completed", &Value::Null)?;
    a["id"] = json!("clear");
    a["session_epoch"] = json!(5);
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    settle(&store, "first", true)?;
    settle(&store, "clear", false)?;
    for runtime in ["codex", "pi"] {
        let mut retry = turn("retry");
        retry["config"]["runtime"] = json!(runtime);
        assert!(open(&store, &retry)?.1["thread_id"].is_null());
    }
    Ok(())
}

#[test]
fn counterless_claim_keeps_shared_epoch_and_moved_epoch_rejects_exact_resume() -> Result<()> {
    let (_dir, store, db) = fixture()?;
    db.execute(
        "INSERT INTO session_epochs VALUES('ops','room','conversation:room',4)",
        [],
    )?;
    let mut a = turn("first");
    a["conversation"] = json!({"id":"room"});
    assert_eq!(open(&store, &a)?.1["thread_id"], "old");
    settle(&store, "first", false)?;
    a["id"] = json!("again");
    a["session_epoch"] = json!(4);
    assert_eq!(open(&store, &a)?.1["thread_id"], "old");
    settle(&store, "again", false)?;
    a["session_epoch"] = json!(5);
    a["continue_thread"] = json!("old");
    assert!(matches!(open(&store, &a), Err(e) if e.is::<LostThread>()));
    assert!(open(&store, &turn("native"))?.1["thread_id"].is_null());
    Ok(())
}

#[test]
fn older_key_cannot_cross_a_computer_fence_and_exact_key_must_match_it() -> Result<()> {
    for (name, counter, expected) in [
        ("conversation:room", 7, None),
        ("root:room:public", 6, None),
        ("root:room:public", 7, Some("old")),
    ] {
        let (_dir, store, db) = fixture()?;
        db.execute("UPDATE sessions SET conversation=?1", [name])?;
        db.execute(
            "INSERT INTO session_epochs VALUES('ops',?1,?2,?3)",
            params!["\0computer", name, counter],
        )?;
        let mut a = turn("fenced");
        a["session_fence"] = json!(7);
        assert_eq!(open(&store, &a)?.1["thread_id"].as_str(), expected);
    }
    Ok(())
}

#[test]
fn refusal_and_invalid_ids_never_reach_provider_or_exact_continuations() -> Result<()> {
    let (_dir, store, db) = fixture()?;
    db.execute_batch(
        "INSERT INTO session_repo_rules VALUES('refused:old','1');
         UPDATE sessions SET thread='../invalid' WHERE runtime='pi';",
    )?;
    let mut a = turn("exact");
    a["continue_thread"] = json!("old");
    assert!(matches!(open(&store, &a), Err(e) if e.is::<LostThread>()));
    let (plan, settings) = open(&store, &turn("next"))?;
    assert!(settings["thread_id"].is_null());
    assert_eq!(plan.session(false)["why"], "resume_failed");
    let mut pi = turn("pi");
    pi["config"]["runtime"] = json!("pi");
    assert!(open(&store, &pi)?.1["thread_id"].is_null());
    Ok(())
}

#[test]
fn isolated_and_disposable_turns_leave_unbound_history_alone() -> Result<()> {
    let (_dir, store, _db) = fixture()?;
    for (key, value) in [
        ("principal", json!("synthetic-actor")),
        ("worktree", json!("isolated")),
        ("fresh_session", json!(true)),
        ("fork_thread", json!("parent")),
        ("subscriptions", json!(["plan"])),
    ] {
        let mut a = turn(key);
        a[key] = value;
        assert!(open(&store, &a)?.1["thread_id"].is_null());
        settle(&store, key, false)?;
    }
    let mut a = turn("profile");
    a["config"]["profile"] = json!("named");
    assert!(open(&store, &a)?.1["thread_id"].is_null());
    let mut settings = turn("fallback")["config"].clone();
    Plan::open(&store, &turn("fallback"), &mut settings, true)?;
    assert!(settings["thread_id"].is_null());
    assert_eq!(open(&store, &turn("ordinary"))?.1["thread_id"], "old");
    Ok(())
}
