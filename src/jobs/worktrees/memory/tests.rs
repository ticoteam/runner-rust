use super::git;
use crate::jobs::{Jobs, worktrees::Checkouts};
use anyhow::Result;
use serde_json::json;
use std::fs;

#[tokio::test]
async fn staged_memory_retry_preserves_the_base_index_and_working_copy() -> Result<()> {
    let root = tempfile::tempdir()?;
    let jobs = Jobs::new(root.path())?;
    let seed = json!({"repo":"demo/base","files":{"AGENT.md":"keep","code.txt":"original"}});
    jobs.worktree("seed", &seed).await?;
    let attempt = json!({"bot":"demo","config":{"repo":"demo/base"}});
    let checkout = Checkouts::default()
        .prepare(root.path(), &attempt)
        .await?
        .unwrap();
    let dir = &checkout.directory;
    assert!(!dir.join("AGENT.md").exists());
    git(dir, &["rm", "AGENTS.md"]).await?;
    fs::write(dir.join("code.txt"), "staged")?;
    git(dir, &["add", "code.txt"]).await?;
    fs::write(dir.join("code.txt"), "edited again")?;
    fs::create_dir(dir.join("memory"))?;
    fs::write(dir.join("memory/lesson"), "lesson")?;
    fs::create_dir(dir.join("knowledge"))?;
    fs::write(dir.join("knowledge/fact"), "fact")?;
    git(dir, &["add", "knowledge/fact"]).await?;

    // Block the branch update after Git has prepared the memory commit.
    let head = git(dir, &["rev-parse", "HEAD"]).await?;
    let index = dir.join(".git/index");
    let before = fs::read(&index)?;
    let lock = dir.join(".git/refs/heads/main.lock");
    fs::write(&lock, "fixture writer")?;
    assert!(checkout.commit_memory("blocked").await.is_err());
    assert_eq!(fs::read(index)?, before);
    assert!(!dir.join(".git/index.lock").try_exists()?);
    assert_eq!(git(dir, &["rev-parse", "HEAD"]).await?, head);
    assert_eq!(fs::read_to_string(&lock)?, "fixture writer");
    fs::remove_file(lock)?;

    assert!(checkout.commit_memory("retry").await?);
    assert!(!checkout.commit_memory("repeat").await?);
    assert_eq!(git(dir, &["rev-parse", "HEAD^"]).await?, head);
    assert_eq!(
        git(dir, &["show", "--format=", "--name-only", "HEAD"]).await?,
        "knowledge/fact\nmemory/lesson"
    );
    assert_eq!(
        git(dir, &["show", "HEAD:AGENTS.md"]).await?,
        crate::services::instructions("keep", false)?.trim_end()
    );
    assert_eq!(git(dir, &["show", "HEAD:code.txt"]).await?, "original");
    assert_eq!(git(dir, &["show", ":code.txt"]).await?, "staged");
    assert_eq!(fs::read_to_string(dir.join("code.txt"))?, "edited again");
    assert_eq!(
        git(dir, &["status", "--porcelain"]).await?,
        "D  AGENTS.md\nMM code.txt"
    );
    Ok(())
}

#[tokio::test]
async fn memory_pass_discards_its_commits_and_edits_without_reusing_a_task() -> Result<()> {
    let root = tempfile::tempdir()?;
    let jobs = Jobs::new(root.path())?;
    let repo = super::Repository::new(&jobs.root, "demo/pass")?;
    repo.seed(&json!({"files":{"instructions":"keep"}})).await?;
    repo.sync().await?;
    let original = git(&repo.source, &["rev-parse", "HEAD"]).await?;
    let turns = Checkouts::default();
    let mut row = json!({"bot":"demo","task":{"id":"task"},"config":{"repo":"demo/pass"}});
    let regular = turns.prepare(root.path(), &row).await?.unwrap();
    fs::write(regular.directory.join("draft"), "ongoing")?;
    let saved = regular.directory.clone();
    drop(regular);
    row["config"]["memory_pass"] = json!(true);
    let pass = turns.prepare(root.path(), &row).await?.unwrap();
    let path = pass.directory.clone();
    assert!(pass.is_pass() && path != saved && path != repo.base);
    fs::write(path.join("outside"), "scratch")?;
    git(&path, &["add", "outside"]).await?;
    git(&path, &["commit", "-m", "scratch"]).await?;
    fs::create_dir(path.join("memory"))?;
    fs::write(path.join("memory/lesson"), "tentative")?;
    assert!(pass.commit_memory("run").await.is_err());
    let changes = pass.discard_pass().await?;
    assert_eq!(changes.len(), 2);
    assert!(changes[0].starts_with("commit "));
    assert_eq!(changes[1], "memory/lesson");
    drop(pass);
    assert!(!path.try_exists()?);
    let quiet = turns.prepare(root.path(), &row).await?.unwrap();
    assert!(quiet.discard_pass().await?.is_empty());
    assert_eq!(
        git(&quiet.directory, &["rev-parse", "HEAD"]).await?,
        original
    );
    let abandoned = quiet.directory.clone();
    fs::write(abandoned.join("lost"), "discard on cancellation")?;
    drop(quiet);
    assert!(!abandoned.try_exists()?);
    assert_eq!(fs::read_to_string(saved.join("draft"))?, "ongoing");
    for dir in [&repo.source, &repo.base, &repo.mirror, &saved] {
        assert_eq!(git(dir, &["rev-parse", "HEAD"]).await?, original);
    }
    row["task"] = serde_json::Value::Null;
    assert!(turns.prepare(root.path(), &row).await.is_err());
    row["worktree"] = json!({"repo":"demo/pass"});
    assert!(turns.prepare(root.path(), &row).await.is_err());
    Ok(())
}

#[tokio::test]
async fn stateless_session_publishes_task_work_but_never_stages_its_memory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let jobs = Jobs::new(root.path())?;
    let repo = super::Repository::new(&jobs.root, "demo/stateless")?;
    repo.seed(&json!({"files":{"memory/old":"original"}}))
        .await?;
    let attempt = json!({"bot":"demo","lane":"task:task","task":{"id":"task"},
        "config":{"repo":repo.name,"stateless":true,"session":"bot"}});
    let turns = Checkouts::default();
    let checkout = turns.prepare(root.path(), &attempt).await?.unwrap();
    let dir = &checkout.directory;
    assert_ne!(dir, &repo.base);
    fs::write(dir.join("code"), "finished")?;
    git(dir, &["add", "code"]).await?;
    git(dir, &["commit", "-m", "Task work"]).await?;
    fs::write(dir.join("memory/new"), "local only")?;
    checkout.finish_memory("once", true).await?;
    assert_eq!(
        git(dir, &["status", "--porcelain", "-uall"]).await?,
        "?? memory/new"
    );
    assert_eq!(fs::read_to_string(dir.join("memory/new"))?, "local only");
    assert!(!repo.source.join("memory/new").try_exists()?);
    assert_eq!(fs::read_to_string(repo.source.join("code"))?, "finished");
    assert_eq!(
        git(&repo.source, &["log", "-1", "--format=%B"]).await?,
        "Task work\n\nTico-Run: once"
    );
    Ok(())
}

#[tokio::test]
async fn staged_session_publishes_only_memory_without_losing_the_index() -> Result<()> {
    let root = tempfile::tempdir()?;
    let jobs = Jobs::new(root.path())?;
    let repo = super::Repository::new(&jobs.root, "demo/staged")?;
    repo.seed(&json!({"files":{"AGENT.md":"guide","code":"original"}}))
        .await?;
    let row = json!({"bot":"demo","lane":"task:issue","config":{"repo":repo.name}});
    let checkout = Checkouts::default()
        .prepare(root.path(), &row)
        .await?
        .unwrap();
    let dir = &checkout.directory;
    assert!(!dir.join("AGENT.md").exists());
    git(dir, &["rm", "AGENTS.md"]).await?;
    fs::write(dir.join("code"), "staged")?;
    git(dir, &["add", "code"]).await?;
    fs::write(dir.join("code"), "edited")?;
    fs::create_dir(dir.join("knowledge"))?;
    fs::write(dir.join("knowledge/fact"), "fact")?;
    checkout.finish_memory("staged", false).await?;
    assert_eq!(git(dir, &["show", ":code"]).await?, "staged");
    assert_eq!(fs::read_to_string(dir.join("code"))?, "edited");
    assert_eq!(
        git(dir, &["status", "--porcelain"]).await?,
        "D  AGENTS.md\nMM code"
    );
    assert_eq!(
        fs::read_to_string(repo.source.join("AGENTS.md"))?,
        crate::services::instructions("guide", false)?
    );
    assert_eq!(fs::read_to_string(repo.source.join("code"))?, "original");
    assert_eq!(
        fs::read_to_string(repo.source.join("knowledge/fact"))?,
        "fact"
    );
    Ok(())
}
