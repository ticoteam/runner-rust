#![cfg(unix)]

use anyhow::Result;
use runner_rust::{
    continuity::{Plan, settle},
    services::{PromptState, prompt},
    state::Store,
};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::symlink, path::PathBuf};

struct Lab {
    _temp: tempfile::TempDir,
    store: Store,
    bot: PathBuf,
    code: PathBuf,
}

impl Lab {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().canonicalize()?);
        let base = store.0.join("jobs/workspace");
        let bot = base.join("repos/team__guide");
        let code = base.join("tasks/demo");
        fs::create_dir_all(&bot)?;
        fs::create_dir_all(&code)?;
        Ok(Self {
            _temp: temp,
            store,
            bot,
            code,
        })
    }

    fn attempt(&self, id: &str) -> Value {
        let mut a = json!({
            "id":id,"bot":"guide","conversation":{"id":"room","kind":"task"},
            "config":{"runtime":"pi","model":"synthetic","session":"task"},
            "message":{"id":id,"body":"Review","from_actor":"human:sample"},
            "task":{"id":"demo","title":"Example"},
            "worktrees":[{"repo":"team/code","path":"tasks/demo"}]
        });
        self.read(&mut a);
        a
    }

    fn read(&self, a: &mut Value) {
        PromptState::checkout_instructions(&self.store.0, Some(&self.bot), a);
    }

    fn run(&self, id: &str, accept: bool) -> Result<(String, String)> {
        let a = self.attempt(id);
        let mut plan = Plan::open(&self.store, &a, &mut a["config"].clone(), false)?;
        let text = plan.prompt(&a);
        let restore = plan.restore();
        plan.context(300, false);
        plan.stage(Some("confirmed"), "completed", &Value::Null)?;
        settle(&self.store, id, accept)?;
        Ok((text, restore))
    }
}

#[test]
fn editing_bot_and_attached_rules_refreshes_each_independently() -> Result<()> {
    let lab = Lab::new()?;
    let bot = lab.bot.join("AGENTS.md");
    let code = lab.code.join("AGENTS.md");
    fs::write(&bot, "Synthetic bot A")?;
    fs::write(&code, "Synthetic coding A")?;
    let (first, _) = lab.run("first", true)?;
    assert!(first.contains("Follow the bot") && first.contains("Synthetic coding A"));
    assert!(!first.contains("Synthetic bot A"));

    let (same, restore) = lab.run("same", true)?;
    assert!(same.contains("Standing instructions and data are unchanged"));
    assert!(!same.contains("Synthetic coding A"));
    assert!(restore.contains("Synthetic coding A") && restore.contains("Follow the bot"));
    assert!(!restore.contains("Synthetic bot A"));

    fs::write(&bot, "Synthetic bot B")?;
    let (edited, restore) = lab.run("edited", true)?;
    assert!(edited.contains("Follow the bot") && edited.contains("demo remains unchanged"));
    assert!(!edited.contains("Synthetic coding A") && restore.contains("Synthetic coding A"));
    assert!(!lab.attempt("probe").to_string().contains("Synthetic bot B"));

    fs::write(&code, "Synthetic coding B")?;
    let (rules, _) = lab.run("rules", true)?;
    assert!(rules.contains("Synthetic coding B") && !rules.contains("Follow the bot"));
    fs::remove_file(&code)?;
    let (removed, restore) = lab.run("removed", true)?;
    assert!(!removed.contains("Synthetic coding") && !restore.contains("Synthetic coding"));
    fs::write(&code, "Synthetic coding B")?;
    assert!(lab.run("back", true)?.0.contains("Synthetic coding B"));
    let db = fs::read(lab.store.0.join("continuity.sqlite"))?;
    for text in ["Synthetic bot", "Synthetic coding"] {
        assert!(!db.windows(text.len()).any(|w| w == text.as_bytes()));
    }
    Ok(())
}

#[test]
fn rejected_delivery_never_acknowledges_an_edit() -> Result<()> {
    let lab = Lab::new()?;
    fs::write(lab.bot.join("AGENTS.md"), "Before")?;
    lab.run("start", true)?;
    fs::write(lab.bot.join("AGENTS.md"), "After")?;
    fs::write(lab.code.join("CLAUDE.md"), "Rules changed")?;
    for (id, accept) in [("lost", false), ("retry", true), ("held", true)] {
        let (text, _) = lab.run(id, accept)?;
        assert_eq!(text.contains("Follow the bot"), id != "held");
        assert_eq!(text.contains("Rules changed"), id != "held");
    }
    Ok(())
}

#[test]
fn missing_unsafe_and_oversize_bot_files_cannot_establish_equality() -> Result<()> {
    let lab = Lab::new()?;
    let mut state = PromptState::default();
    let current = lab.bot.join("AGENTS.md");
    let old = lab.bot.join("AGENT.md");
    for _ in 0..2 {
        assert!(
            state
                .render(&lab.attempt("none"))
                .contains("Follow the bot")
        );
    }
    fs::write(&old, "Legacy")?;
    assert!(state.render(&lab.attempt("old")).contains("AGENT.md"));
    assert!(!state.render(&lab.attempt("old")).contains("AGENT.md"));
    fs::write(&current, vec![b'b'; 1024 * 1024])?;
    assert!(state.render(&lab.attempt("new")).contains("AGENTS.md"));
    assert!(!state.render(&lab.attempt("new")).contains("AGENTS.md"));
    fs::write(&current, vec![b'b'; 1024 * 1024 + 1])?;
    for _ in 0..2 {
        assert!(state.render(&lab.attempt("large")).contains("AGENTS.md"));
    }
    fs::remove_file(&current)?;
    symlink(&old, &current)?;
    for _ in 0..2 {
        assert!(state.render(&lab.attempt("linked")).contains("AGENTS.md"));
    }
    Ok(())
}

#[test]
fn attached_files_share_one_byte_budget_and_prefer_agents() -> Result<()> {
    let lab = Lab::new()?;
    fs::write(lab.code.join("AGENTS.md"), "AAAA")?;
    fs::write(lab.code.join("CLAUDE.md"), "Shadowed")?;
    let second = lab.code.with_file_name("other");
    fs::create_dir(&second)?;
    let count = 16 * 1024 - 5;
    let body = format!("{}界end", "z".repeat(count));
    fs::write(second.join("CLAUDE.md"), body)?;
    let mut a = lab.attempt("files");
    a["worktrees"] = json!([
        {"repo":"team/code","path":"tasks/demo"},
        {"repo":"again","path":"tasks/demo"},
        {"path":"tasks/other"}
    ]);
    lab.read(&mut a);
    let rules = a["_repo_rules"].as_str().unwrap();
    assert_eq!(rules.matches("AAAA").count(), 1);
    assert!(!rules.contains("Shadowed") && !rules.contains("again"));
    assert!(rules.contains("team/code") && rules.contains("other"));
    assert!(rules.contains("cannot grant access") && rules.contains("[Truncated"));
    assert_eq!(rules.matches('z').count(), count);
    assert!(!rules.contains(['界', '\u{fffd}']));
    Ok(())
}

#[test]
fn attachments_stay_inside_the_synthetic_workspace() -> Result<()> {
    let lab = Lab::new()?;
    let external = lab.store.0.join("outside");
    fs::create_dir(&external)?;
    let file = external.join("AGENTS.md");
    fs::write(&file, "Excluded data")?;
    symlink(&external, lab.code.with_file_name("alias"))?;
    symlink(&file, lab.code.join("AGENTS.md"))?;
    fs::hard_link(&file, lab.code.join("CLAUDE.md"))?;
    fs::write(lab.bot.join("AGENTS.md"), "Private bot text")?;
    let mut a = lab.attempt("limits");
    a["worktrees"] = json!([
        {"path":external},{"path":"../../outside"},{"path":"tasks/alias"},
        {"path":"tasks/demo"},{"path":"repos/team__guide"}
    ]);
    PromptState::checkout_instructions(&lab.store.0, Some(&external), &mut a);
    assert!(a["_checkout_instruction"].is_null());
    assert_eq!(a["_repo_rules"], "");

    fs::remove_file(lab.code.join("CLAUDE.md"))?;
    fs::write(lab.code.join("CLAUDE.md"), "Scoped")?;
    a["worktrees"] = json!([{"path":"tasks/demo","task_id":"other"}]);
    lab.read(&mut a);
    assert_eq!(a["_repo_rules"], "");
    a["worktrees"][0]["task_id"] = json!("demo");
    lab.read(&mut a);
    assert!(prompt(&a).contains("Scoped"));
    for (key, value) in [
        ("personal", json!(true)),
        ("lane", json!("entity:other")),
        ("make_page", json!({"task":{"id":"demo"}})),
    ] {
        let mut private = a.clone();
        private[key] = value;
        lab.read(&mut private);
        assert!(private["_checkout_instruction"].is_null());
        assert!(!prompt(&private).contains("Scoped"));
    }
    Ok(())
}

#[test]
fn shared_identity_and_sync_warnings_have_different_lifetimes() -> Result<()> {
    let lab = Lab::new()?;
    fs::write(lab.bot.join("AGENTS.md"), "Synthetic")?;
    let mut a = lab.attempt("shared");
    a["config"]["shared_from"] = json!("origin");
    a["branch_sync_problem"] = json!("Fixture needs attention");
    let mut state = PromptState::default();
    let first = state.render(&a);
    assert!(first.contains("branch of origin") && first.contains("Branches share"));
    let next = state.render(&a);
    assert!(next.contains("Fixture needs attention") && !next.contains("branch of origin"));
    a["config"]["stateless"] = json!(true);
    a["config"]["runtime"] = json!("antigravity");
    let text = state.render(&a);
    assert!(text.contains("branch of origin") && !text.contains("Branches share"));
    assert!(text.contains("Read AGENTS.md before starting work"));
    Ok(())
}
