use anyhow::Result;
use runner_rust::{
    continuity::{Plan, apply_source, settle},
    providers::choices,
    state::Store,
};
use serde_json::{Value, json};

fn task(id: &str, compact: bool) -> Value {
    json!({
        "id":id, "job_id":"job", "bot":"ops", "conversation":{"id":"room"},
        "task":{"id":"case", "checkpoint":"Review draft"},
        "message":{"id":id, "body":"Continue"},
        "config":{
            "runtime":"codex", "model":"primary", "compact_first":compact,
            "fallback":{"harness":"pi", "model":"backup"}
        }
    })
}

fn open(store: &Store, attempt: &Value, hop: bool) -> Result<(Plan, Value)> {
    let mut settings = choices(&attempt["config"]).remove(usize::from(hop));
    let plan = Plan::open(store, attempt, &mut settings, hop)?;
    Ok((plan, settings))
}

#[test]
fn oversized_task_restarts_the_fallback_and_keeps_the_primary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let first = task("first", false);
    let (mut primary, _) = open(&store, &first, false)?;
    let (mut side, _) = open(&store, &first, true)?;
    primary.stage(Some("main"), "completed", &Value::Null)?;
    side.stage(Some("old"), "completed", &Value::Null)?;
    settle(&store, "first", true)?;

    let mut retry = task("retry", true);
    retry["history"] = json!([
        {"id":"before", "body":"Initial requirements"},
        {"id":"hidden", "body":"Private reply", "audience_limited":true},
        {"id":"first", "body":"Prior cursor"}
    ]);
    let (_, settings) = open(&store, &retry, false)?;
    assert_eq!(settings["thread_id"], "main");
    assert_eq!(settings["compact_first"], true);
    let (mut next, settings) = open(&store, &retry, true)?;
    assert!(settings.get("thread_id").is_none());
    assert_eq!(next.session(false)["why"], "fallback_side");
    let prompt = next.prompt(&retry);
    assert!(prompt.contains("Review draft"));
    assert!(prompt.contains("Initial requirements"));
    assert!(!prompt.contains("Private reply"));
    next.stage(Some("replacement"), "completed", &Value::Null)?;
    settle(&store, "retry", true)?;

    let later = task("later", false);
    assert_eq!(open(&store, &later, false)?.1["thread_id"], "main");
    assert_eq!(open(&store, &later, true)?.1["thread_id"], "replacement");
    Ok(())
}

#[test]
fn a_lost_replacement_keeps_the_side_workspace_and_thread() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut side, _) = open(&store, &task("start", false), true)?;
    side.stage(Some("old"), "completed", &Value::Null)?;
    settle(&store, "start", true)?;
    let (mut next, cfg) = open(&store, &task("lost", true), true)?;
    assert!(cfg.get("thread_id").is_none());
    next.stage(Some("unaccepted"), "completed", &Value::Null)?;
    settle(&store, "lost", false)?;
    let (again, cfg) = open(&store, &task("again", false), true)?;
    assert_eq!(cfg["thread_id"], "old");
    assert_eq!(again.key, side.key);
    Ok(())
}

#[test]
fn compact_first_preserves_an_exact_source_continuation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut side, _) = open(&store, &task("first", false), true)?;
    side.stage(Some("exact"), "failed", &json!("usage limit reached"))?;
    settle(&store, "first", true)?;
    let mut retry = task("resume", true);
    retry["source_continuation"] = side.source(Some("exact")).unwrap();
    apply_source(&mut retry)?;
    let (_, settings) = open(&store, &retry, false)?;
    assert_eq!(settings["thread_id"], "exact");
    assert_eq!(settings["require_existing_session"], true);
    assert_eq!(settings["compact_first"], true);
    Ok(())
}

#[test]
fn only_the_named_model_can_override_the_turn_window() {
    let mut cfg = json!({
        "runtime":"claude", "model":"main", "compact_at":120000,
        "fallback":{"harness":"codex", "model":"named", "compact_at":80000}
    });
    assert_eq!(choices(&cfg)[1]["compact_at"], 80000);
    cfg["default_fallbacks"] = json!([cfg["fallback"]]);
    cfg["fallback"]["compact_at"] = Value::Null;
    assert_eq!(choices(&cfg)[1]["compact_at"], 120000);
    cfg["fallback"] = Value::Null;
    assert_eq!(choices(&cfg)[1]["compact_at"], 120000);
    cfg["gateway_ready"] = json!(true);
    cfg["default_fallbacks"] = json!([{"harness":"pi", "model":"tico-a", "compact_at":40000}]);
    cfg["gateway_fallback"] = json!("tico-b");
    let selected = choices(&cfg);
    assert_eq!(selected[1]["model"], "tico-b");
    assert_eq!(selected[1]["compact_at"], 120000);
}
