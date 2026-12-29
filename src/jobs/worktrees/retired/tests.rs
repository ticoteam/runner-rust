use super::super::{Jobs, Repository, git};
use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    repo: Repository,
    row: Value,
    published: String,
}

async fn commit(dir: &Path, message: &str) -> Result<String> {
    git(dir, &["commit", "--allow-empty", "-m", message]).await?;
    git(dir, &["rev-parse", "HEAD"]).await
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let repo = Repository::new(&jobs.root, "demo/project")?;
        repo.seed(&json!({"files":{"file":"original"}})).await?;
        repo.sync().await?;
        git(&repo.source, &["switch", "-c", "topic"]).await?;
        let published = commit(&repo.source, "published").await?;
        git(&repo.source, &["switch", "main"]).await?;
        let row = json!({
            "repo":"demo/project","id":"link1234","task_id":"task123456",
            "branch":"topic","setup_command":"true",
            "recovery":{"branch":"topic","fallback_branch":"replacement","published_head":published}
        });
        Ok(Self {
            root,
            jobs,
            repo,
            row,
            published,
        })
    }

    async fn prepare(&self) -> Result<Value> {
        self.jobs.worktree("prepare", &self.row).await
    }

    fn untouched(&self) {
        assert!(!self.repo.workspace.join("tasks/task123456").exists());
        assert!(!self.jobs.root.join("links/link1234.json").exists());
    }
}

#[tokio::test]
async fn published_history_advances_a_compatible_local_branch() -> Result<()> {
    let mut f = Fixture::new().await?;
    git(&f.repo.base, &["branch", "topic"]).await?;
    let detail = json!({"checkout_state":"queued","recovery":f.row["recovery"].take()});
    f.row["detail_json"] = json!(detail.to_string());
    let result = f.prepare().await?;
    assert_eq!(result["last_commit"], f.published);
    assert_eq!(result["checkout_state"], "ready");
    assert_eq!(result["branch"], "topic");
    let published = git(&f.repo.source, &["rev-parse", "topic"]).await?;
    assert_eq!(published, f.published);
    Ok(())
}

#[tokio::test]
async fn compatible_local_work_can_extend_a_newer_snapshot() -> Result<()> {
    let mut f = Fixture::new().await?;
    let source = &f.repo.source;
    git(source, &["switch", "-c", "wip/link1234", "topic"]).await?;
    let snapshot = commit(source, "saved work").await?;
    git(source, &["switch", "main"]).await?;
    f.repo.sync().await?;
    let base = &f.repo.base;
    git(base, &["switch", "-c", "topic", &snapshot]).await?;
    let local = commit(base, "more work").await?;
    git(base, &["switch", "main"]).await?;
    f.row["recovery"]["published_heads"] = json!([f.published, snapshot]);
    let result = f.prepare().await?;
    assert_eq!(result["last_commit"], local);
    assert!(result["snapshot_skipped"].is_null());
    assert_eq!(git(source, &["rev-parse", "wip/link1234"]).await?, snapshot);
    Ok(())
}

#[tokio::test]
async fn separate_local_work_blocks_registration_until_a_snapshot_joins_it() -> Result<()> {
    let f = Fixture::new().await?;
    let base = &f.repo.base;
    git(base, &["switch", "-c", "topic"]).await?;
    let local = commit(base, "local").await?;
    git(base, &["switch", "main"]).await?;
    let error = f.prepare().await.unwrap_err();
    assert!(error.to_string().contains("separate history"));
    f.untouched();
    assert_eq!(git(base, &["rev-parse", "topic"]).await?, local);

    let source = &f.repo.source;
    git(source, &["switch", "-c", "wip/task1234-link12", "topic"]).await?;
    git(source, &["fetch", base.to_str().unwrap(), "topic"]).await?;
    git(source, &["merge", "--no-edit", "FETCH_HEAD"]).await?;
    let joined = git(source, &["rev-parse", "HEAD"]).await?;
    assert_eq!(f.prepare().await?["last_commit"], joined);
    assert_eq!(git(source, &["rev-parse", "topic"]).await?, f.published);
    Ok(())
}

#[tokio::test]
async fn rewritten_or_incomplete_reports_leave_the_branch_absent() -> Result<()> {
    let mut f = Fixture::new().await?;
    let source = &f.repo.source;
    let newer = commit(source, "later report").await?;
    git(source, &["branch", "-f", "topic", "main"]).await?;
    assert!(f.prepare().await.is_err());
    git(source, &["branch", "-f", "topic", &f.published]).await?;
    for reports in [json!([f.published, newer]), json!([f.published, "bad"])] {
        f.row["recovery"]["published_heads"] = reports;
        assert!(f.prepare().await.is_err());
        f.untouched();
        assert!(f.repo.resolve("refs/heads/topic").await?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn missing_source_ignores_a_stale_fetch_and_local_tip_on_replay() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.repo.sync().await?;
    git(&f.repo.base, &["branch", "topic", &f.published]).await?;
    git(&f.repo.source, &["branch", "-D", "topic"]).await?;
    let current = commit(&f.repo.source, "new default").await?;
    let result = f.prepare().await?;
    assert_eq!(result["last_commit"], current);
    assert_eq!(result["branch"], "replacement");
    assert_eq!(result["recovery_branch_missing"], true);
    let retained = git(&f.repo.base, &["rev-parse", "topic"]).await?;
    assert_eq!(retained, f.published);
    f.jobs = Jobs::new(f.root.path())?;
    assert_eq!(f.prepare().await?["last_commit"], current);
    f.row["recovery"]["fallback_branch"] = json!("other");
    assert!(f.prepare().await.is_err());
    assert!(f.jobs.worktree("inspect", &f.row).await.is_err());
    Ok(())
}

#[tokio::test]
async fn fallback_must_be_new_and_match_the_record() -> Result<()> {
    let mut f = Fixture::new().await?;
    git(&f.repo.source, &["branch", "-D", "topic"]).await?;
    git(&f.repo.base, &["branch", "replacement"]).await?;
    assert!(f.prepare().await.is_err());
    f.row["recovery"]["fallback_branch"] = json!("tico-session/task");
    assert!(f.prepare().await.is_err());
    f.row["recovery"]["fallback_branch"] = json!("fresh");
    f.row["branch"] = json!("other");
    assert!(f.prepare().await.is_err());
    f.row["branch"] = json!("fresh");
    git(&f.repo.source, &["branch", "fresh"]).await?;
    assert!(f.prepare().await.is_err());
    git(&f.repo.source, &["branch", "-d", "fresh"]).await?;
    git(&f.repo.source, &["branch", "-m", "main", "renamed"]).await?;
    assert!(f.prepare().await.is_err());
    f.untouched();
    git(&f.repo.source, &["branch", "-m", "renamed", "main"]).await?;
    assert_eq!(f.prepare().await?["branch"], "fresh");
    Ok(())
}

#[tokio::test]
async fn legacy_snapshot_recovers_a_deleted_task_and_reports_unrelated_work() -> Result<()> {
    let f = Fixture::new().await?;
    let source = &f.repo.source;
    git(source, &["branch", "-m", "topic", "wip/task1234"]).await?;
    let next = f.prepare().await?;
    assert_eq!(next["branch"], "topic");
    assert_eq!(next["last_commit"], f.published);
    assert!(next["recovery_branch_missing"].is_null());

    let f = Fixture::new().await?;
    let source = &f.repo.source;
    git(source, &["switch", "-c", "wip/link1234"]).await?;
    let other = commit(source, "unrelated").await?;
    let next = f.prepare().await?;
    assert_eq!(next["last_commit"], f.published);
    assert_eq!(next["snapshot_skipped"], "refs/remotes/origin/wip/link1234");
    assert_eq!(git(source, &["rev-parse", "HEAD"]).await?, other);
    Ok(())
}
