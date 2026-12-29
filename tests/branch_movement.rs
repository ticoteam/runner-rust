//! A task branch rebased by another checkout, through the public worktree
//! operations. Every repository is a disposable local fixture.
use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .stdin(Stdio::null())
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "fixture Git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

struct Fixture {
    _root: tempfile::TempDir,
    jobs: Jobs,
    base: PathBuf,
    source: PathBuf,
    /// The builder's checkout of `topic`.
    tree: PathBuf,
    /// The commit the builder made before the branch moved.
    before: String,
}

impl Fixture {
    /// One task commit on `topic`, then a newer main in the source and base.
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let state = root.path().canonicalize()?.join("jobs");
        let mut f = Self {
            _root: root,
            jobs,
            base: state.join("workspace/repos/demo__project"),
            source: state.join("sources/demo__project"),
            tree: state.join("workspace/tasks/first/app"),
            before: String::new(),
        };
        f.main(json!({"shared":"one\n"})).await?;
        f.run("add", json!({})).await?;
        fs::write(f.tree.join("note"), "task\n")?;
        git(&f.tree, &["add", "note"])?;
        git(&f.tree, &["commit", "-qm", "Task"])?;
        f.before = f.head()?;
        Ok(f)
    }

    async fn main(&self, files: Value) -> Result<()> {
        let input = json!({"repo":"demo/project", "files":files});
        self.jobs.worktree("seed", &input).await?;
        self.jobs.worktree("sync", &input).await?;
        Ok(())
    }

    async fn run(&self, operation: &str, extra: Value) -> Result<Value> {
        let mut row = json!({"repo":"demo/project", "task_id":"first", "link_id":"link",
            "branch":"topic", "path":"tasks/first/app"});
        for (key, value) in extra.as_object().into_iter().flatten() {
            row[key] = value.clone();
        }
        self.jobs.worktree(operation, &row).await
    }

    /// Take the builder's branch in a second checkout and rebase it there.
    async fn moved() -> Result<Self> {
        let f = Self::new().await?;
        f.main(json!({"shared":"two\n", "other":"main moved\n"}))
            .await?;
        let owner = f.base.with_file_name("owner");
        let path = owner.to_str().expect("fixture path");
        git(
            &f.base,
            &["worktree", "add", "-q", "--detach", path, "origin/main"],
        )?;
        let take = ["checkout", "-q", "--ignore-other-worktrees", "topic"];
        git(&owner, &take)?;
        git(&owner, &["rebase", "-q", "origin/main"])?;
        ensure!(f.head()? != f.before, "fixture branch did not move");
        ensure!(f.status()?.contains("other"), "fixture lacks a stale index");
        Ok(f)
    }

    fn head(&self) -> Result<String> {
        git(&self.tree, &["rev-parse", "HEAD"])
    }

    fn status(&self) -> Result<String> {
        git(&self.tree, &["status", "--porcelain"])
    }

    fn text(&self, name: &str) -> Result<String> {
        Ok(fs::read_to_string(self.tree.join(name))?)
    }

    /// Publish the task's rebased commit from the source and merge it, while
    /// the builder's checkout stays on its own copy from before the rebase.
    async fn merged_elsewhere() -> Result<Self> {
        let f = Self::new().await?;
        let base = f.base.to_str().expect("fixture path");
        git(&f.source, &["fetch", "-q", base, "topic:topic"])?;
        f.main(json!({"other":"main moved\n"})).await?;
        git(&f.source, &["rebase", "-q", "main", "topic"])?;
        git(&f.source, &["checkout", "-q", "main"])?;
        git(&f.source, &["merge", "-q", "--ff-only", "topic"])?;
        ensure!(
            f.head()? == f.before && git(&f.source, &["rev-parse", "main"])? != f.before,
            "fixture was not rebased elsewhere"
        );
        Ok(f)
    }
}

#[tokio::test]
async fn checkout_follows_its_branch_after_a_rebase_elsewhere() -> Result<()> {
    let f = Fixture::moved().await?;
    let head = f.head()?;
    let seen = f.run("inspect", json!({})).await?;
    assert_eq!(seen["dirty_files"], 0);
    assert_eq!(seen["last_commit"], json!(head));
    assert_eq!(f.status()?, "");
    assert_eq!(f.text("shared")?, "two\n");
    assert_eq!(f.text("other")?, "main moved\n");
    assert_eq!(f.text("note")?, "task\n");
    // The second pass finds nothing left to do.
    let log = git(&f.tree, &["log", "-g", "--format=%H", "HEAD", "--"])?;
    assert_eq!(log.lines().next(), Some(head.as_str()));
    f.run("inspect", json!({})).await?;
    let again = git(&f.tree, &["log", "-g", "--format=%H", "HEAD", "--"])?;
    assert_eq!(log, again);
    Ok(())
}

#[tokio::test]
async fn real_edit_keeps_a_moved_checkout_exactly_as_it_is() -> Result<()> {
    for staged in [false, true] {
        let f = Fixture::moved().await?;
        fs::write(f.tree.join("note"), "task, edited\n")?;
        if staged {
            git(&f.tree, &["add", "note"])?;
        }
        let status = f.status()?;
        let index = git(&f.tree, &["write-tree"])?;
        f.run("inspect", json!({})).await?;
        assert_eq!(f.status()?, status);
        assert_eq!(git(&f.tree, &["write-tree"])?, index);
        assert_eq!(f.text("note")?, "task, edited\n");
        assert_eq!(f.text("shared")?, "one\n");
    }
    Ok(())
}

#[tokio::test]
async fn staged_revert_by_the_builder_is_not_a_moved_branch() -> Result<()> {
    let f = Fixture::moved().await?;
    // The builder caught up by itself, then staged its own revert.
    git(&f.tree, &["reset", "-q", "--hard", "HEAD"])?;
    git(&f.tree, &["revert", "--no-commit", "HEAD"])?;
    // Leave only the staged change, not Git's note that a revert is open.
    git(&f.tree, &["revert", "--quit"])?;
    let status = f.status()?;
    assert_eq!(status, "D  note");
    f.run("inspect", json!({})).await?;
    assert_eq!(f.status()?, status);
    assert!(!f.tree.join("note").try_exists()?);
    Ok(())
}

#[tokio::test]
async fn commit_after_a_move_does_not_undo_the_new_main() -> Result<()> {
    let f = Fixture::moved().await?;
    let moved = f.head()?;
    f.run("commit", json!({"files":{"next":"more\n"}})).await?;
    let changed = git(&f.tree, &["diff", "--name-status", &moved, "HEAD"])?;
    assert_eq!(changed, "A\tnext");
    Ok(())
}

#[tokio::test]
async fn cleanup_after_a_move_saves_the_branch_without_a_snapshot() -> Result<()> {
    let f = Fixture::moved().await?;
    let moved = f.head()?;
    let gone = f.run("remove", json!({"task_closed":true})).await?;
    assert_eq!(gone["state"], "removed");
    assert!(!f.tree.try_exists()?);
    assert_eq!(git(&f.base, &["rev-parse", "topic"])?, moved);
    let saved = git(&f.source, &["rev-parse", "refs/heads/wip/link"])?;
    assert_eq!(saved, moved);
    Ok(())
}

#[tokio::test]
async fn release_frees_the_old_copy_of_a_commit_merged_after_a_rebase() -> Result<()> {
    let f = Fixture::merged_elsewhere().await?;
    let release = json!({"release":true, "task_closed":false});
    let gone = f.run("remove", release).await?;
    assert_eq!(gone["state"], "removed");
    assert!(!f.tree.try_exists()?);
    Ok(())
}

#[tokio::test]
async fn release_keeps_a_later_commit_the_rebased_branch_lacks() -> Result<()> {
    let f = Fixture::merged_elsewhere().await?;
    fs::write(f.tree.join("note"), "task, more\n")?;
    git(&f.tree, &["commit", "-qam", "More"])?;
    let head = f.head()?;
    let release = json!({"release":true, "task_closed":false});
    let kept = f.run("remove", release).await.unwrap_err();
    assert_eq!(kept.to_string(), "kept unpublished commits");
    assert_eq!(f.head()?, head);
    assert_eq!(f.text("note")?, "task, more\n");
    Ok(())
}
