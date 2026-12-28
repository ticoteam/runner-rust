use anyhow::Result;
use runner_rust::{
    continuity::{Plan, settle},
    services::prompt,
    state::Store,
};
use serde_json::{Value, json};

fn turn(id: &str) -> Value {
    json!({
        "id":id,"bot":"guide","conversation":{"id":"room","kind":"task"},
        "config":{"runtime":"pi","model":"synthetic","session":"task"},
        "message":{"id":id,"body":"Check this","from_actor":"human:sample"},
        "task":{"id":"a","title":"Synthetic task","checkpoint":"Checkpoint A"},
        "pipeline_notes":{"pipeline":"Pipeline alpha","stage":"Stage one"},
        "_repo_rules":"Synthetic repository instruction",
        "run_header":format!("Final card {id}")
    })
}

fn open(store: &Store, a: &Value) -> Result<Plan> {
    Plan::open(store, a, &mut a["config"].clone(), false)
}

fn commit(store: &Store, a: &Value, mut plan: Plan) -> Result<()> {
    plan.stage(Some("confirmed"), "completed", &Value::Null)?;
    settle(store, a["id"].as_str().unwrap(), true)
}

#[test]
fn accepted_context_shortens_only_unchanged_sections() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let first = turn("one");
    let mut plan = open(&store, &first)?;
    let text = plan.prompt(&first);
    assert!(text.contains("Checkpoint A") && text.contains("Pipeline alpha"));
    assert_eq!(
        plan.notes(),
        Some(json!({"pipeline":"given","stage":"given"}))
    );
    plan.context(2_000, false);
    commit(&store, &first, plan)?;

    let mut second = turn("two");
    second["task"]["updated_at"] = json!("now");
    second["task"]["checkpoint"] = json!("Checkpoint B");
    second["pipeline_notes"]["stage"] = json!("Stage two");
    let mut plan = open(&store, &second)?;
    let text = plan.prompt(&second);
    for hidden in [
        "Checkpoint B",
        "Pipeline alpha",
        "Stage one",
        "Synthetic repository instruction",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    assert!(text.contains("Assigned task a remains unchanged") && text.contains("Stage two"));
    assert!(text.contains("Tico-Run: two") && text.ends_with("Final card two"));
    assert_eq!(
        plan.notes(),
        Some(json!({"pipeline":"held","stage":"given"}))
    );
    let restore = plan.restore();
    assert!(
        restore.contains("Pipeline alpha") && restore.contains("Synthetic repository instruction")
    );
    assert!(!restore.contains("Stage two") && !restore.contains("Final card"));
    plan.context(2_500, false);
    commit(&store, &second, plan)?;

    let mut third = turn("three");
    third["config"]["task_model"] = json!({"model":"synthetic"});
    third["task"]["title"] = json!("Changed work");
    third["pipeline_notes"] = json!({"stage":" "});
    third["_repo_rules"] = json!("Changed rules");
    let mut plan = open(&store, &third)?;
    let text = plan.prompt(&third);
    assert!(text.contains("Checkpoint A") && text.contains("Changed work"));
    assert!(text.contains("Changed rules") && text.contains("stage notes are retired"));
    assert_eq!(
        plan.notes(),
        Some(json!({"pipeline":"retracted","stage":"retracted"}))
    );
    plan.context(2_700, false);
    commit(&store, &third, plan)?;
    third["id"] = json!("four");
    let plan = open(&store, &third)?;
    assert!(!plan.prompt(&third).contains("are retired"));
    assert_eq!(plan.notes(), None);

    let data = std::fs::read(dir.path().join("continuity.sqlite"))?;
    for secret in [
        "Pipeline alpha",
        "Changed rules",
        "Checkpoint A",
        "Changed work",
    ] {
        assert!(!data.windows(secret.len()).any(|s| s == secret.as_bytes()));
    }
    Ok(())
}

#[test]
fn restoring_after_compaction_updates_receipts_and_forces_a_full_next_turn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    for id in ["first", "second", "third"] {
        let mut a = turn(id);
        a["config"]["runtime"] = json!("claude");
        let mut plan = open(&store, &a)?;
        let text = plan.prompt(&a);
        if id == "second" {
            assert!(plan.restore().contains("Stage one"));
            assert_eq!(
                plan.notes(),
                Some(json!({"pipeline":"held","stage":"held"}))
            );
            plan.refreshed();
        } else {
            assert!(text.contains("Stage one") && plan.restore().is_empty());
        }
        assert_eq!(
            plan.notes(),
            Some(json!({"pipeline":"given","stage":"given"}))
        );
        plan.context(100, id == "second");
        commit(&store, &a, plan)?;
    }
    Ok(())
}

#[test]
fn uncertain_usage_or_compaction_keeps_full_prompts() -> Result<()> {
    for (runtime, used, compacted) in [
        ("pi", 0, false),
        ("pi", 150_000, false),
        ("pi", 50, true),
        ("claude", 149_999, false),
        ("codex", 100, false),
        ("antigravity", 100, false),
    ] {
        let dir = tempfile::tempdir()?;
        let store = Store(dir.path().to_owned());
        let mut first = turn("one");
        first["config"]["runtime"] = json!(runtime);
        let mut plan = open(&store, &first)?;
        plan.prompt(&first);
        if used > 0 {
            plan.context(used, compacted);
        }
        commit(&store, &first, plan)?;
        first["id"] = json!("two");
        let plan = open(&store, &first)?;
        let text = plan.prompt(&first);
        assert!(
            text.contains("Pipeline alpha") && text.contains("Synthetic repository instruction")
        );
        assert_eq!(
            plan.notes(),
            Some(json!({"pipeline":"given","stage":"given"}))
        );
    }
    Ok(())
}

#[test]
fn only_an_accepted_goal_revision_can_be_held() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut attempt = turn("lost");
    attempt["task"]["goal"] = json!({"goal_id":"g","objective":"Finish the draft"});
    attempt["chat_goal"] = json!({"id":"g","updated_at":"r1","status":"active"});
    let mut plan = open(&store, &attempt)?;
    assert!(plan.prompt(&attempt).contains("Waiting on:"));
    plan.stage(Some("confirmed"), "completed", &Value::Null)?;
    settle(&store, "lost", false)?;

    for (id, revision, pending) in [
        ("retry", "r1", true),
        ("same", "r1", false),
        ("new", "r2", true),
    ] {
        attempt["id"] = json!(id);
        attempt["chat_goal"]["updated_at"] = json!(revision);
        let plan = open(&store, &attempt)?;
        let text = plan.prompt(&attempt);
        assert_eq!(text.contains("Waiting on:"), pending);
        assert!(text.contains("Finish the draft") && text.ends_with("Final card lost"));
        commit(&store, &attempt, plan)?;
    }
    for control in [json!({"command":"brief"}), json!({"goal_action":"pause"})] {
        attempt["id"] = json!("control");
        attempt["message"]["refs"] = control;
        attempt["message"]["body"] = json!("/custom exact   ");
        let plan = open(&store, &attempt)?;
        assert_eq!(plan.prompt(&attempt), "/custom exact   ");
        assert_eq!(plan.notes(), None);
        settle(&store, "control", false)?;
    }
    Ok(())
}

#[test]
fn warm_history_carries_only_eligible_messages_since_the_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let first = turn("first");
    commit(&store, &first, open(&store, &first)?)?;
    let mut a = turn("current");
    a["history"] = json!([
        {"id":"past","body":"before cursor"},
        {"id":"first","body":"previous"},
        {"id":"batch","from_actor":"human:p","body":"collected","refs":{
            "live":{"kind":"batch"},"answer":"historical answer","attachments":["earlier file"]}},
        {"id":"same","from_actor":"bot:guide","body":"provider knows","same_session":true},
        {"id":"auto","from_actor":"bot:guide","body":"outside automation","refs":{"run":"x","automation":true}},
        {"id":"limited","body":"restricted","audience_limited":true},
        {"id":"current","body":"already here"},
        {"id":"later","body":"postdated"}
    ]);
    a["message"]["refs"] =
        json!({"answer":"current answer","attachments":["current file"],"comment":"related"});
    a["deferred"] = json!("Deferred summary");
    a["next_run"] = json!([{"title":"New assignment"}]);
    a["notes"] = json!(["FYI"]);
    let text = open(&store, &a)?.prompt(&a);
    for hidden in [
        "before cursor",
        "provider knows",
        "restricted",
        "already here",
        "postdated",
    ] {
        assert!(!text.contains(hidden));
    }
    let mut rest = text.as_str();
    for phrase in [
        "Conversation history",
        "human:p (batch responses)",
        "historical answer",
        "earlier file",
        "outside automation",
        "Pipeline alpha",
        "Stage one",
        "Current message",
        "current answer",
        "related",
        "current file",
        "Deferred summary",
        "New assignment",
        "FYI",
        "Final card current",
    ] {
        rest = rest
            .split_once(phrase)
            .unwrap_or_else(|| panic!("missing {phrase}"))
            .1;
    }
    Ok(())
}

#[test]
fn task_sources_and_personal_data_are_scoped() {
    let mut a = turn("page");
    a["bot"] = json!("assistant");
    a["conversation"] = json!({"scope":"personal","owner_actor":"human:sample","kind":"chat"});
    a["message"]["refs"] =
        json!({"assistant":true,"from_page":{"page":"goals","label":"Targets","body":"page body"}});
    a["learned"] =
        json!({"personal":["Shortlists"],"company":{"taught":"A rule"},"strategy":"Plan"});
    a["finance"] = json!({"lines":["Visible figure",{"raw":"outside brief"}],"detail":"ledger"});
    a["_proxied_tools"] =
        json!([{"name":"demo","env":"DEMO_KEY","url_env":"DEMO_URL","value":"hidden value"}]);
    let rows: Vec<_> = (0..11)
        .map(|n| {
            json!({"id":format!("source-{n}"), "version":2,
        "updated_at":"2026-01-01T12:00:00Z", "title":"Example\nline", "body":"document body"})
        })
        .collect();
    a["task_context"] =
        json!({"pages":rows, "meetings":[{"id":"session","transcript":"full transcript"}]});
    let text = prompt(&a);
    for shown in [
        "source-9 v2 2026-01-01 Example line",
        "Task meetings",
        "Targets",
        "Shortlists",
        "A rule",
        "Visible figure",
        "$DEMO_URL",
        "$DEMO_KEY",
    ] {
        assert!(text.contains(shown), "{shown}");
    }
    for hidden in [
        "source-10",
        "page body",
        "goals card",
        "outside brief",
        "ledger",
        "hidden value",
        "document body",
        "full transcript",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    a["message"]["from_actor"] = json!("bot:other");
    assert!(!prompt(&a).contains("Shortlists"));
    a["conversation"]["scope"] = json!("shared");
    a["message"]["from_actor"] = json!("human:sample");
    assert!(!prompt(&a).contains("A rule"));
}
