use super::*;
use crate::jobs::process::git;
use anyhow::Result;
use serde_json::json;
use std::fs;

#[tokio::test(start_paused = true)]
async fn reuse_expires_from_fetch_start_and_only_for_eligible_turns() {
    let mut record = History::default();
    let start = Instant::now();
    tokio::time::advance(Duration::from_secs(14)).await;
    record.record("one", start);
    assert_eq!(record.plan(true, "one", false).0, Fetch::SameAttempt);
    assert_eq!(record.plan(true, "other", false).0, Fetch::Foreground);
    assert_eq!(record.plan(false, "one", true).0, Fetch::Foreground);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(record.plan(true, "one", false).0, Fetch::Foreground);
    assert_eq!(record.plan(true, "other", true).0, Fetch::Chat);
    tokio::time::advance(Duration::from_secs(285)).await;
    assert_eq!(record.plan(true, "other", true).0, Fetch::Foreground);
    let mut row = claim("one");
    row["personal"] = json!(true);
    assert!(chat(&row));
    row["task"] = json!({"id":"task"});
    assert!(!chat(&row));
    row["task"] = Value::Null;
    row["config"]["memory_pass"] = json!(true);
    assert!(!chat(&row));
    assert!(shared(&json!({"shared_from":"origin"})));
    assert!(!shared(&json!({"shared":false,"shared_from":""})));
}

fn claim(id: &str) -> Value {
    json!({"bot":"demo","config":{"repo":"fixture/main"},"generation":1,
        "message":{"from_actor":"human:reader"},"id":id})
}

async fn seed(jobs: &Jobs, value: &str) -> Result<String> {
    let input = json!({"repo":"fixture/main","files":{"note":value}});
    let reply = jobs.worktree("seed", &input).await?;
    Ok(reply["revision"].as_str().unwrap().to_owned())
}

async fn idle(turns: &Checkouts) -> Result<()> {
    let history = turns.0.lock().unwrap()["demo"].history.clone();
    tokio::time::timeout(Duration::from_secs(10), async {
        while history.lock().unwrap().running {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn recent_chat_stages_only_the_private_ref_and_next_chat_promotes_it() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let turns = Checkouts::default();
    let initial = seed(&jobs, "one").await?;
    let base = turns.prepare(root, &claim("a")).await?.unwrap().directory;
    let head = base.join(".git/FETCH_HEAD");
    fs::write(&head, "sentinel")?;
    let new = seed(&jobs, "two").await?;
    turns.prepare(root, &claim("b")).await?;
    idle(&turns).await?;
    assert_eq!(fs::read_to_string(base.join("note"))?, "one");
    assert_eq!(git(&base, &["rev-parse", "origin/main"]).await?, initial);
    let staged = "refs/tico/fetched/origin/main";
    assert_eq!(git(&base, &["rev-parse", staged]).await?, new);
    assert_eq!(fs::read_to_string(&head)?, "sentinel");
    turns.prepare(root, &claim("c")).await?;
    idle(&turns).await?;
    assert_eq!(fs::read_to_string(base.join("note"))?, "two");
    assert_eq!(git(&base, &["rev-parse", "origin/main"]).await?, new);
    seed(&jobs, "three").await?;
    turns.pushed(root, &[json!("unknown")]);
    assert_eq!(git(&base, &["rev-parse", staged]).await?, new);
    turns.pushed(root, &[json!("demo"), json!("demo")]);
    idle(&turns).await?;
    turns.prepare(root, &claim("d")).await?;
    idle(&turns).await?;
    assert_eq!(fs::read_to_string(base.join("note"))?, "three");
    assert_eq!(fs::read_to_string(&head)?, "sentinel");
    seed(&jobs, "four").await?;
    let mut moved = claim("e");
    moved["generation"] = json!(2);
    turns.prepare(root, &moved).await?;
    assert_eq!(fs::read_to_string(base.join("note"))?, "four");
    assert_ne!(fs::read_to_string(head)?, "sentinel");
    Ok(())
}

#[tokio::test]
async fn same_attempt_applies_its_fetch_after_dirty_files_are_cleared() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let turns = Checkouts::default();
    seed(&jobs, "one").await?;
    let base = turns.prepare(root, &claim("a")).await?.unwrap().directory;
    let note = base.join("note");
    fs::write(&note, "local")?;
    seed(&jobs, "two").await?;
    let mut task = claim("task");
    task["task"] = json!({"id":"issue"});
    let session = turns.prepare(root, &task).await?.unwrap();
    assert_ne!(session.directory, base);
    assert_eq!(session.warning, turns.warning("demo"));
    drop(session);
    assert!(turns.warning("demo").unwrap().contains("uncommitted"));
    assert_eq!(fs::read_to_string(&note)?, "local");
    fs::write(&note, "one")?;
    seed(&jobs, "three").await?;
    turns.prepare(root, &task).await?;
    assert_eq!(fs::read_to_string(&note)?, "two");
    assert!(turns.warning("demo").is_none());
    task["id"] = json!("next");
    turns.prepare(root, &task).await?;
    assert_eq!(fs::read_to_string(note)?, "three");
    Ok(())
}

#[tokio::test]
async fn failed_prefetch_and_rewritten_history_force_a_foreground_fetch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let turns = Checkouts::default();
    seed(&jobs, "one").await?;
    let base = turns.prepare(root, &claim("a")).await?.unwrap().directory;
    let source = root.join("jobs/sources/fixture__main");
    let away = root.join("away");
    fs::rename(&source, &away)?;
    turns.prepare(root, &claim("b")).await?;
    idle(&turns).await?;
    fs::rename(&away, &source)?;
    seed(&jobs, "two").await?;
    turns.prepare(root, &claim("c")).await?;
    assert_eq!(fs::read_to_string(base.join("note"))?, "two");
    git(&source, &["reset", "--hard", "HEAD~1"]).await?;
    let rewritten = seed(&jobs, "alternate").await?;
    turns.prepare(root, &claim("d")).await?;
    idle(&turns).await?;
    turns.prepare(root, &claim("e")).await?;
    assert!(turns.warning("demo").unwrap().contains("diverged"));
    assert_eq!(fs::read_to_string(base.join("note"))?, "two");
    assert_eq!(git(&base, &["rev-parse", "origin/main"]).await?, rewritten);
    assert!(git(&base, &["for-each-ref", "refs/tico"]).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn shared_turn_rebases_clean_changes_and_aborts_conflicts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let turns = Checkouts::default();
    let mut row = claim("a");
    row["config"]["shared"] = json!(true);
    seed(&jobs, "one").await?;
    let base = turns.prepare(root, &row).await?.unwrap().directory;
    fs::write(base.join("local"), "keep")?;
    seed(&jobs, "two").await?;
    row["id"] = json!("b");
    turns.prepare(root, &row).await?;
    assert!(turns.warning("demo").unwrap().contains("uncommitted"));
    assert_eq!(fs::read_to_string(base.join("note"))?, "one");
    git(&base, &["add", "local"]).await?;
    git(&base, &["commit", "-m", "add local"]).await?;
    turns.prepare(root, &row).await?;
    assert!(turns.warning("demo").is_none());
    assert_eq!(fs::read_to_string(base.join("note"))?, "two");
    assert_eq!(fs::read_to_string(base.join("local"))?, "keep");
    fs::write(base.join("note"), "mine")?;
    git(&base, &["commit", "-am", "edit note"]).await?;
    let old = git(&base, &["rev-parse", "HEAD"]).await?;
    seed(&jobs, "three").await?;
    row["id"] = json!("c");
    turns.prepare(root, &row).await?;
    assert!(turns.warning("demo").unwrap().contains("rebased"));
    assert_eq!(git(&base, &["rev-parse", "HEAD"]).await?, old);
    assert_eq!(fs::read_to_string(base.join("note"))?, "mine");
    assert!(git(&base, &["status", "--porcelain"]).await?.is_empty());
    Ok(())
}
