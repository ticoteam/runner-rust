use super::{MAIN, Repository, git};
use crate::jobs::{
    Jobs,
    worktrees::{Checkout, Checkouts},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::fs;

struct Fixture {
    checkout: Checkout,
    repo: Repository,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let name = "demo/dirty";
        let repo = Repository::new(&jobs.root, name)?;
        repo.seed(&json!({"files":{"notes":"original","memory/old":"old"}}))
            .await?;
        let checkout = Checkouts::default()
            .prepare(root.path(), &json!({"bot":"demo","config":{"repo":name}}))
            .await?
            .unwrap();
        fs::write(repo.base.join("notes"), "unrelated draft")?;
        fs::write(repo.base.join("memory/lesson"), "remember this")?;
        Ok(Self {
            checkout,
            repo,
            _root: root,
        })
    }

    // Advance the other writer's source only, leaving origin/main stale.
    async fn advance(&self, files: Value) -> Result<String> {
        self.repo.seed(&json!({"files":files})).await?;
        git(&self.repo.source, &["rev-parse", MAIN]).await
    }

    async fn assert_refused(&self, incoming: &str) -> Result<()> {
        let dir = &self.repo.base;
        let parent = git(dir, &["rev-parse", "HEAD^"]).await?;
        assert_eq!(parent, git(&self.repo.mirror, &["rev-parse", MAIN]).await?);
        assert_eq!(
            git(dir, &["show", "HEAD:memory/lesson"]).await?,
            "remember this"
        );
        assert_eq!(
            git(&self.repo.source, &["rev-parse", MAIN]).await?,
            incoming
        );
        assert_eq!(git(dir, &["ls-files", "-u"]).await?, "");
        assert_eq!(git(dir, &["stash", "list"]).await?, "");
        assert!(!dir.join(".git/MERGE_HEAD").try_exists()?);
        assert!(!dir.join("upstream").try_exists()?);
        Ok(())
    }
}

#[tokio::test]
async fn dirty_memory_retries_a_rejected_push_without_stashing() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = &f.repo.base;
    let incoming = f.advance(json!({"upstream":"new"})).await?;
    assert!(f.checkout.commit_memory("dirty").await?);
    let tip = git(dir, &["rev-parse", "HEAD"]).await?;
    assert_eq!(git(dir, &["rev-parse", "HEAD^2"]).await?, incoming);
    assert_eq!(git(&f.repo.source, &["rev-parse", MAIN]).await?, tip);
    assert_eq!(git(&f.repo.mirror, &["rev-parse", MAIN]).await?, tip);
    assert_eq!(
        git(&f.repo.mirror, &["log", "-1", "--format=%s", "main^1"]).await?,
        "Memory from run dirty"
    );
    assert_eq!(
        git(&f.repo.mirror, &["show", "main:memory/lesson"]).await?,
        "remember this"
    );
    assert_eq!(
        git(&f.repo.mirror, &["show", "main:notes"]).await?,
        "original"
    );
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "unrelated draft");
    assert_eq!(fs::read_to_string(dir.join("upstream"))?, "new");
    assert_eq!(git(dir, &["stash", "list"]).await?, "");
    assert!(!f.checkout.commit_memory("repeat").await?);
    Ok(())
}

#[tokio::test]
async fn dirty_catch_up_keeps_an_ignored_file_newly_tracked_by_main() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = &f.repo.base;
    fs::create_dir_all(dir.join(".git/info"))?;
    fs::write(dir.join(".git/info/exclude"), "scratch\n")?;
    fs::write(dir.join("scratch"), "ignored draft")?;
    let incoming = f
        .advance(json!({"scratch":"tracked","upstream":"new"}))
        .await?;
    let problem = f.checkout.commit_memory("ignored").await.unwrap_err();
    assert!(problem.to_string().contains("scratch"));
    f.assert_refused(&incoming).await?;
    assert_eq!(fs::read_to_string(dir.join("scratch"))?, "ignored draft");
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "unrelated draft");
    assert_eq!(git(dir, &["show", ":notes"]).await?, "original");
    Ok(())
}

#[tokio::test]
async fn dirty_catch_up_names_staged_paths_and_keeps_both_versions() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = &f.repo.base;
    git(dir, &["add", "notes"]).await?;
    fs::write(dir.join("notes"), "later changes")?;
    let incoming = f.advance(json!({"upstream":"new"})).await?;
    let problem = f
        .checkout
        .commit_memory("staged")
        .await
        .unwrap_err()
        .to_string();
    assert!(problem.contains("staged") && problem.contains("notes"));
    f.assert_refused(&incoming).await?;
    assert_eq!(
        git(dir, &["diff", "--cached", "--name-only"]).await?,
        "notes"
    );
    assert_eq!(git(dir, &["show", ":notes"]).await?, "unrelated draft");
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "later changes");
    Ok(())
}

#[tokio::test]
async fn dirty_memory_does_not_publish_an_unrelated_local_commit() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = &f.repo.base;
    let original = git(dir, &["rev-parse", MAIN]).await?;
    git(dir, &["commit", "-m", "local only", "--", "notes"]).await?;
    let problem = f.checkout.commit_memory("held").await.unwrap_err();
    assert!(problem.to_string().contains("unpublished local history"));
    assert_eq!(git(&f.repo.source, &["rev-parse", MAIN]).await?, original);
    assert_eq!(git(&f.repo.mirror, &["rev-parse", MAIN]).await?, original);
    assert_eq!(git(dir, &["show", "HEAD:notes"]).await?, "unrelated draft");
    assert_eq!(
        git(dir, &["show", "HEAD:memory/lesson"]).await?,
        "remember this"
    );
    Ok(())
}

#[tokio::test]
async fn memory_notes_keep_both_appends_but_state_conflicts_stay_local() -> Result<()> {
    let root = tempfile::tempdir()?;
    let jobs = Jobs::new(root.path())?;
    let repo = Repository::new(&jobs.root, "demo/notes")?;
    repo.seed(&json!({"files":{"memory/notes.md":"initial\n","memory/state.md":"ready\n"}}))
        .await?;
    let turns = Checkouts::default();
    let mut row = json!({"bot":"demo","config":{"repo":repo.name}});
    for lane in ["main", "task:issue"] {
        row["lane"] = json!(lane);
        let checkout = turns.prepare(root.path(), &row).await?.unwrap();
        let dir = &checkout.directory;
        let notes = dir.join("memory/notes.md");
        let before = fs::read_to_string(&notes)?;
        fs::write(&notes, format!("{before}mine {lane}\n"))?;
        repo.seed(&json!({"files":{"memory/notes.md":format!("{before}other {lane}\n")}}))
            .await?;
        checkout.finish_memory("notes", false).await?;
        let after = fs::read_to_string(&notes)?;
        assert!(after.contains(&format!("mine {lane}\n")));
        assert!(after.contains(&format!("other {lane}\n")));
        assert!(!after.contains("<<<<<<<"));
        assert_eq!(
            fs::read_to_string(repo.source.join("memory/notes.md"))?,
            after
        );
        assert!(!dir.join(".gitattributes").try_exists()?);
        assert!(!repo.base.join(".git/info/attributes").try_exists()?);
        assert_eq!(git(dir, &["status", "--porcelain"]).await?, "");
    }
    let checkout = turns.prepare(root.path(), &row).await?.unwrap();
    let dir = &checkout.directory;
    fs::write(dir.join("memory/state.md"), "mine\n")?;
    repo.seed(&json!({"files":{"memory/state.md":"theirs\n"}}))
        .await?;
    let problem = checkout.finish_memory("state", false).await.unwrap_err();
    assert!(problem.to_string().contains("memory/state.md"));
    assert_eq!(fs::read_to_string(dir.join("memory/state.md"))?, "mine\n");
    assert_eq!(
        fs::read_to_string(repo.source.join("memory/state.md"))?,
        "theirs\n"
    );
    assert_eq!(git(dir, &["status", "--porcelain"]).await?, "");
    assert_eq!(git(dir, &["ls-files", "-u"]).await?, "");
    Ok(())
}
