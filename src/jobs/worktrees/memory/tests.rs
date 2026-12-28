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
    git(dir, &["rm", "AGENT.md"]).await?;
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
    assert_eq!(git(dir, &["show", "HEAD:AGENT.md"]).await?, "keep");
    assert_eq!(git(dir, &["show", "HEAD:code.txt"]).await?, "original");
    assert_eq!(git(dir, &["show", ":code.txt"]).await?, "staged");
    assert_eq!(fs::read_to_string(dir.join("code.txt"))?, "edited again");
    assert_eq!(
        git(dir, &["status", "--porcelain"]).await?,
        "D  AGENT.md\nMM code.txt"
    );
    Ok(())
}
