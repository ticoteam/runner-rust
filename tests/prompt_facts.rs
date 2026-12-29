use runner_rust::services::{PromptState, prompt};
use serde_json::{Value, json};

fn ask() -> Value {
    json!({
        "id":"run-a","bot":"planner",
        "config":{"runtime":"pi"},
        "conversation":{"id":"room-a","kind":"chat","scope":"personal","owner_actor":"human:lea"},
        "message":{"id":"note-a","from_actor":"human:lea","body":"Check the plan"}
    })
}

#[test]
fn current_sender_and_message_identify_work_even_when_rules_are_held() {
    let mut a = ask();
    let mut state = PromptState::default();
    let first = state.render(&a);
    assert!(first.contains("--for <sender> --from-message <message-id>"));
    assert!(first.contains("human:lea [note-a]") && first.contains("tico health check"));
    assert!(first.contains("opening sentence") && first.contains("complete list"));
    a["message"] = json!({"id":"note-b","from_actor":"human:sol","body":"Check every option"});
    let next = state.render(&a);
    assert!(next.contains("human:sol [note-b]") && next.contains("opening sentence"));
    assert!(!next.contains("note-a") && !state.restore.contains("human:lea"));
    assert!(state.restore.contains("--from-message"));
    for sender in ["bot:planner", "keeper", ""] {
        a["message"]["from_actor"] = json!(sender);
        a["principal"] = json!("human:lea");
        let text = prompt(&a);
        assert!(!text.contains("--from-message") && !text.contains("opening sentence"));
    }
}

#[test]
fn page_references_preserve_attribution_and_quote_only_pointer_fields() {
    let mut a = ask();
    a["message"]["refs"] = json!({
        "from_page":{"page":"goals","label":"Targets\n\"quoted\"","body":"private page",
            "item":{"kind":"goal","id":"g4","text":"private item"}},
        "page":{"path":"ignored route"},"comment":"visible comment"
    });
    let text = prompt(&a);
    assert!(text.contains("tico page card --page goals --for human:lea --rows"));
    let (_, fields) = text.split_once("Current message references:\n").unwrap();
    let refs: Value = serde_json::from_str(fields.lines().next().unwrap()).unwrap();
    assert_eq!(refs["from_page"]["item"], json!({"id":"g4","kind":"goal"}));
    for hidden in ["private page", "private item", "ignored route"] {
        assert!(!text.contains(hidden));
    }
    a["message"]["from_actor"] = json!("bot:helper");
    assert!(!prompt(&a).contains("tico page card"));
    a["message"]["from_actor"] = json!("human:lea");
    a["config"]["assistant_bot"] = json!("planner");
    a["message"]["refs"]["assistant"] = json!(true);
    let private = prompt(&a);
    assert!(private.contains("Assist human:lea privately") && private.contains("visible comment"));
    assert_eq!(private.matches(r#"Targets\n\"quoted\""#).count(), 1);
    for hidden in [
        "tico page card",
        "from_page",
        "--from-message",
        "private item",
    ] {
        assert!(!private.contains(hidden));
    }
    a["message"]["refs"] = json!({"page":{"path":"#/files","title":"Drafts","body":"hidden"}});
    let fallback = prompt(&a);
    assert!(fallback.contains("#/files") && fallback.contains("Drafts"));
    assert!(!fallback.contains("privately") && !fallback.contains("hidden"));
    a["message"]["refs"]["from_page"] = json!({"page":"tools","label":{"body":"hidden"}});
    let malformed = prompt(&a);
    assert!(!malformed.contains("hidden") && !malformed.contains("#/files"));
}

#[test]
fn current_updates_and_spoken_instructions_survive_a_short_prompt() {
    let mut a = ask();
    a["bot"] = json!("assistant");
    a["message"]["refs"] = json!({"assistant":true,"updates":true});
    a["learned"] = json!({"personal":[],"strategy":"Brief A"});
    a["finance"] = json!({"lines":["Amount A"]});
    a["updates"] = json!({"updates":[{"text":"Old update"}]});
    let mut state = PromptState::default();
    let first = state.render(&a);
    assert!(first.contains("tico assistant learn") && first.contains("Amount A"));
    a["id"] = json!("run-b");
    a["message"]["refs"]["voice"] = json!(true);
    a["message"]["refs"]["page"] = json!({"path":"#/updates"});
    a["branch_sync_problem"] = json!("branch drift");
    a["updates"] = json!({"updates":[{"text":"Fresh update","link":"#/daily?x=7&u=2"}]});
    a["run_header"] = json!("Card B");
    let next = state.render(&a);
    assert!(next.starts_with("Standing instructions") && next.ends_with("Card B"));
    for fact in [
        "Speak first",
        "branch drift",
        "#/updates",
        "Fresh update",
        "#/daily?x=7&u=2",
        "Tico-Run: run-b",
    ] {
        assert!(
            next.contains(fact) && !state.restore.contains(fact),
            "{fact}"
        );
    }
    assert!(!next.contains("Old update") && !next.contains("opening sentence"));
    assert!(state.restore.contains("Brief A") && state.restore.contains("Amount A"));
    a["updates"] = Value::Null;
    a["finance"]["lines"] = json!(["Amount B"]);
    let edited = state.render(&a);
    assert!(edited.contains("Amount B") && !edited.contains("Reader-visible updates"));
    let saved = serde_json::to_string(&state).unwrap();
    assert!(!saved.contains("Amount B") && !saved.contains("Brief A"));
}

#[test]
fn checkpoints_follow_the_active_task_and_session() {
    let mut a = ask();
    a["conversation"]["kind"] = json!("task");
    a["task"] = json!({
        "id":"parent","requester":"human:lea","checkpoint":"Parent progress",
        "checkpoint_at":"yesterday","checkpoint_by":"excluded","goal":{"objective":"Finish report"}
    });
    let mut state = PromptState::default();
    let first = state.render(&a);
    assert!(first.contains("Parent progress") && first.contains("tico task worktree setup"));
    assert!(first.contains("Requested by human:lea") && first.contains("Finish report"));
    assert!(!first.contains("excluded") && !first.contains("--from-message"));
    a["_resumed"] = json!(true);
    assert!(!state.render(&a).contains("Parent progress"));
    a["config"]["task_model"] = json!({"model":"synthetic"});
    a["task"]["checkpoint"] = json!("Updated progress");
    a["task"]["checkpoint_at"] = json!("today");
    let held = state.render(&a);
    assert!(held.contains("tico task show parent") && held.contains("(today)\nUpdated progress"));
    assert!(!state.restore.contains("Updated progress"));
    a["task"] = json!({"id":"review","session_task_id":"review","checkpoint":"Review progress"});
    a["config"]["subtask_session"] = json!("own");
    let review = state.render(&a);
    assert!(review.contains("Review progress") && !review.contains("Updated progress"));
    a["config"]["session"] = json!("bot");
    assert!(!state.render(&a).contains("Review progress"));
    a["_side_ran"] = json!(true);
    assert!(state.render(&a).contains("Review progress"));
    a["task"]["checkpoint"] = Value::Null;
    assert!(!state.render(&a).contains("Latest checkpoint"));
}

#[test]
fn stateless_checkout_keeps_branch_and_sync_facts_without_persistence_advice() {
    let mut a = ask();
    a["config"] = json!({"shared":true,"stateless":true,"runtime":"claude"});
    a["branch_sync_problem"] = json!("sync warning");
    a["_session"] = json!({"branch":"task/testing","upstream":"origin/main","path":"omitted"});
    let text = prompt(&a);
    for fact in [
        "Run run-a",
        "task/testing",
        "origin/main",
        "sync warning",
        "Keep no memory",
    ] {
        assert!(text.contains(fact));
    }
    for hidden in [
        "omitted",
        "Tico-Run",
        "memory/",
        "knowledge/",
        "Branches share",
    ] {
        assert!(!text.contains(hidden));
    }
    a["config"]["stateless"] = json!(false);
    let kept = prompt(&a);
    assert!(kept.contains("Tico-Run: run-a") && kept.contains("Branches share"));
    assert!(kept.contains("commit remaining changes") && kept.contains("tico conversation show"));
    a["config"]["memory_pass"] = json!(true);
    let pass = prompt(&a);
    assert!(pass.contains("Review only") && !pass.contains("Tico-Run"));
}

#[test]
fn page_creation_uses_the_supplied_request_in_scratch_only() {
    let mut a = ask();
    a["bot"] = json!("assistant");
    a["conversation"]["owner_actor"] = Value::Null;
    a["learned"] = json!({"personal":["Use headings"]});
    a["make_page"] = json!({"task":{"id":"pin-4","title":"Quarterly overview"}});
    a["task"] = json!({"id":"unrelated-task"});
    a["config"]["runtime"] = json!("antigravity");
    a["_repo_rules"] = json!("checkout text");
    a["run_header"] = json!("Page card");
    let text = prompt(&a);
    assert!(text.ends_with("Page card"));
    for fact in [
        "normal rights",
        "scratch directory",
        "Use headings",
        "Quarterly overview",
        "tico meeting read ID",
        "script-free",
        "tico page publish FILE --task pin-4",
        "reversible",
    ] {
        assert!(text.contains(fact), "{fact}");
    }
    for hidden in [
        "AGENTS.md",
        "tico conversation",
        "tico thread",
        "Tico-Run",
        "checkout text",
        "unrelated-task",
        "tico assistant learn",
    ] {
        assert!(!text.contains(hidden));
    }
    a["conversation"]["owner_actor"] = json!("human:other");
    assert!(!prompt(&a).contains("Use headings"));
}
