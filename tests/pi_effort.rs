use anyhow::Result;
use runner_rust::{
    continuity::{LostThread, Plan, apply_source, settle},
    providers::{Adapter, Effect},
    state::Store,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn writes(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

#[test]
fn changes_precede_the_next_prompt_without_waiting_for_an_ack() -> Result<()> {
    let mut pi = Adapter::new("pi", json!({"reasoning_effort":" HIGH "}))?;
    let thread = pi.thread_id().unwrap().to_owned();
    assert!(pi.args().windows(2).any(|w| w == ["--thinking", "high"]));
    let first = writes(pi.begin("one"));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["type"], "prompt");
    pi.receive(json!({"type":"agent_settled"}));

    pi.refresh_pi_effort(&json!({"reasoning_effort":"xhigh"}));
    let second = writes(pi.begin("two"));
    assert_eq!(second.len(), 2);
    assert_eq!(
        second[0],
        json!({"type":"set_thinking_level","level":"max"})
    );
    assert_eq!(second[1]["message"], "two");
    let refused = json!({"type":"response","command":"set_thinking_level",
        "success":false,"error":"synthetic refusal"});
    assert!(pi.receive(refused.clone()).is_empty());
    assert!(pi.active() && !pi.confirmed());
    pi.receive(json!({"type":"response","command":"prompt","id":second[1]["id"],"success":true}));
    assert!(pi.confirmed());
    let done = pi.receive(json!({"type":"agent_settled"}));
    assert!(
        done.iter()
            .any(|e| matches!(e, Effect::Event(v) if v["kind"] == "turn_completed"))
    );

    // The pinned host remembers the requested level even after a refusal.
    pi.refresh_pi_effort(&json!({"effort":"MAX"}));
    let third = writes(pi.begin("three"));
    assert_eq!(third.len(), 1);
    assert_eq!(third[0]["type"], "prompt");
    assert!(pi.receive(refused).is_empty());
    let failed = pi.receive(json!({"type":"response","command":"prompt",
        "id":third[0]["id"],"success":false,"error":"prompt refused"}));
    assert!(failed.iter().any(|e| matches!(e, Effect::Event(v)
        if v["kind"] == "turn_failed" && v["error"] == "prompt refused")));
    assert_eq!(pi.thread_id(), Some(thread.as_str()));
    Ok(())
}

#[test]
fn compaction_consumes_one_change_and_a_restart_uses_launch_arguments() -> Result<()> {
    let mut pi = Adapter::new("pi", json!({"thread_id":"retained","effort":"max"}))?;
    pi.begin("first");
    pi.receive(json!({"type":"agent_settled"}));
    pi.refresh_pi_effort(&json!({"reasoning_effort":"medium"}));
    let compact = writes(pi.begin("/compact"));
    assert_eq!(compact.len(), 2);
    assert_eq!(
        compact[0],
        json!({"type":"set_thinking_level","level":"low"})
    );
    assert_eq!(compact[1]["type"], "compact");
    pi.receive(json!({"type":"response","command":"set_thinking_level","id":null,"success":true}));
    assert!(pi.active());
    pi.receive(json!({"type":"compaction_end","reason":"manual","result":{}}));
    pi.refresh_pi_effort(&json!({}));
    let prompt = writes(pi.begin("after"));
    assert_eq!(prompt.len(), 1);
    assert_eq!(prompt[0]["type"], "prompt");
    pi.exit(1, "");
    pi.refresh_pi_effort(&json!({"effort":"high"}));
    let args = pi.args();
    assert!(args.windows(2).any(|w| w == ["--thinking", "high"]));
    assert!(args.windows(2).any(|w| w == ["--session-id", "retained"]));
    assert_eq!(writes(pi.begin("restart")).len(), 1);
    Ok(())
}

fn attempt(id: &str, effort: &str) -> Value {
    json!({"id":id,"bot":"ops","lane":"main","conversation":{"id":"room"},
        "config":{"runtime":"pi","model":"fixture","reasoning_effort":effort}})
}

fn open(store: &Store, claim: &Value) -> Result<(Plan, Value)> {
    let mut settings = claim["config"].clone();
    let plan = Plan::open(store, claim, &mut settings, false)?;
    Ok((plan, settings))
}

#[test]
fn one_primary_binding_across_efforts_preserves_ownership_and_fences() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut first, _) = open(&store, &attempt("first", "high"))?;
    assert!(open(&store, &attempt("busy", "max")).is_err());
    first.stage(Some("saved"), "completed", &Value::Null)?;
    settle(&store, "first", true)?;
    let mut next = attempt("next", "max");
    next["continue_thread"] = json!("saved");
    let (second, cfg) = open(&store, &next)?;
    assert_eq!(first.key, second.key);
    assert_eq!(cfg["thread_id"], "saved");
    assert_eq!(cfg["reasoning_effort"], "max");
    assert_eq!(cfg["require_existing_session"], true);
    settle(&store, "next", false)?;
    for field in [
        "model",
        "profile",
        "source",
        "subscription",
        "synthetic_case",
    ] {
        let mut other = next.clone();
        other["config"][field] = json!("different");
        assert!(matches!(open(&store, &other), Err(e) if e.is::<LostThread>()));
    }
    next["session_fence"] = json!(2);
    assert!(matches!(open(&store, &next), Err(e) if e.is::<LostThread>()));
    Ok(())
}

// Construct pre-change database rows from the old key format independently
// of the new lookup, including a prompt digest row tied to the old slot.
fn old_binding(store: &Store, effort: &str, thread: &str) -> Result<()> {
    let mut fresh = attempt("setup", "");
    fresh["fresh_session"] = json!(true);
    open(store, &fresh)?;
    settle(store, "setup", false)?;
    let db = Connection::open(store.0.join("continuity.sqlite"))?;
    let room: String = db.query_row("SELECT room FROM rooms", [], |row| row.get(0))?;
    let digest = |value: Value| format!("{:x}", Sha256::digest(value.to_string()));
    let account = digest(json!([
        "ops", "main", room, null, null, null, null, "pi", "fixture", null, null, null, null,
        effort, null, null
    ]));
    let slot = digest(json!([account, false, "pi", null, null]));
    db.execute(
        "INSERT INTO bindings(slot,room,side,nonce,thread) VALUES(?1,?2,0,?3,?4)",
        params![slot, room, format!("nonce-{thread}"), thread],
    )?;
    db.execute(
        "INSERT INTO prompts(slot,digests) VALUES(?1,?2)",
        params![
            slot,
            r#"{"session":"","digests":{},"native_goal":"revision"}"#
        ],
    )?;
    Ok(())
}

#[test]
fn a_single_old_slot_and_its_prompt_state_move_together() -> Result<()> {
    for (old, requested) in [("", "high"), ("high", "max"), (" Custom ", " Custom ")] {
        let dir = tempfile::tempdir()?;
        let store = Store(dir.path().to_owned());
        old_binding(&store, old, "previous")?;
        let (plan, cfg) = open(&store, &attempt("resume", requested))?;
        assert_eq!(plan.key, "nonce-previous");
        assert_eq!(plan.native_goal(), Some("revision"));
        assert_eq!(cfg["thread_id"], "previous");
        settle(&store, "resume", false)?;
        assert_eq!(open(&store, &attempt("again", "low"))?.0.key, plan.key);
    }
    Ok(())
}

#[test]
fn conflicting_old_slots_never_replace_an_explicit_continuation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    old_binding(&store, "high", "one")?;
    old_binding(&store, "low", "two")?;
    let (_, cfg) = open(&store, &attempt("ambiguous", "max"))?;
    assert!(cfg["thread_id"].is_null());
    settle(&store, "ambiguous", false)?;
    let (first, _) = open(&store, &attempt("exact", "high"))?;
    assert_eq!(first.key, "nonce-one");
    settle(&store, "exact", false)?;
    let mut next = attempt("next", "high");
    next["continue_thread"] = json!("two");
    assert_eq!(open(&store, &next)?.0.key, "nonce-two");
    next["continue_thread"] = json!("unknown");
    assert!(matches!(open(&store, &next), Err(e) if e.is::<LostThread>()));
    Ok(())
}

#[test]
fn a_source_continuation_remains_bound_to_its_recorded_effort() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut claim = attempt("side", "high");
    claim["job_id"] = json!("job");
    let mut settings = claim["config"].clone();
    let mut plan = Plan::open(&store, &claim, &mut settings, true)?;
    plan.stage(Some("side-thread"), "failed", &json!("usage limit reached"))?;
    settle(&store, "side", true)?;
    claim["id"] = json!("resume");
    claim["source_continuation"] = plan.source(Some("side-thread")).unwrap();
    claim["config"]["reasoning_effort"] = json!("low");
    let mut changed = claim.clone();
    changed["source_continuation"]["reasoning_effort"] = json!("max");
    apply_source(&mut changed)?;
    assert!(matches!(open(&store, &changed), Err(e) if e.is::<LostThread>()));
    apply_source(&mut claim)?;
    let (_, cfg) = open(&store, &claim)?;
    assert_eq!(cfg["thread_id"], "side-thread");
    assert_eq!(cfg["reasoning_effort"], "high");
    Ok(())
}
