//! Edits that arrive between the checks and the switch, or that Git's own
//! checks do not report. The ordinary cases are in tests/branch_movement.rs.
use super::*;
use crate::jobs::Jobs;
use serde_json::json;
use std::{fs, path::PathBuf};

struct Fixture {
    _temp: tempfile::TempDir,
    repo: Repository,
    tree: PathBuf,
    admin: PathBuf,
    before: String,
}

impl Fixture {
    /// A checkout of `topic` whose branch was rebased by a second checkout
    /// onto a main that edits `shared` and adds the ignored `new.local`.
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let jobs = Jobs::new(temp.path())?;
        let repo = Repository::new(&jobs.root, "acme/demo")?;
        let files = json!({"shared":"one\n", "same":"same\n", ".gitignore":"*.local\n"});
        repo.seed(&json!({ "files": files })).await?;
        repo.sync().await?;
        let tree = repo.workspace.join("tasks/first/app");
        let path = tree.to_str().context("fixture path")?;
        git(
            &repo.base,
            // Branch auto-tracking rewrites the sealed base config. A local
            // start point gives the same commit without changing any settings.
            &["worktree", "add", "-b", "topic", path, "HEAD"],
        )
        .await?;
        fs::write(tree.join("note"), "task\n")?;
        git(&tree, &["add", "note"]).await?;
        git(&tree, &["commit", "-m", "Task"]).await?;
        let before = git(&tree, &["rev-parse", "HEAD"]).await?;

        fs::write(repo.source.join("shared"), "two\n")?;
        fs::write(repo.source.join("new.local"), "upstream\n")?;
        git(&repo.source, &["add", "-f", "shared", "new.local"]).await?;
        git(&repo.source, &["commit", "-m", "Main"]).await?;
        repo.sync().await?;
        let other = repo.workspace.join("tasks/second/app");
        let path = other.to_str().context("fixture path")?;
        git(
            &repo.base,
            &["worktree", "add", "--detach", path, "origin/main"],
        )
        .await?;
        git(&other, &["checkout", "--ignore-other-worktrees", "topic"]).await?;
        git(&other, &["rebase", "origin/main"]).await?;
        let admin = PathBuf::from(git(&tree, &["rev-parse", "--absolute-git-dir"]).await?);
        ensure!(
            git(&tree, &["rev-parse", "HEAD"]).await? != before,
            "fixture branch did not move"
        );
        Ok(Self {
            _temp: temp,
            repo,
            tree,
            admin,
            before,
        })
    }

    async fn follow(&self) -> Result<bool> {
        self.repo
            .follow_moved_branch(&self.tree, &self.admin, "topic")
            .await
    }

    async fn follow_after(&self, edit: impl FnOnce(&Path) -> Result<()>) -> Result<bool> {
        follow(&self.tree, &self.admin, "topic", edit).await
    }

    async fn status(&self) -> Result<String> {
        git(&self.tree, &["status", "--porcelain"]).await
    }

    fn text(&self, name: &str) -> Result<String> {
        Ok(fs::read_to_string(self.tree.join(name))?)
    }

    async fn index(&self) -> Result<String> {
        git(&self.tree, &["write-tree"]).await
    }
}

fn late(name: &'static str) -> impl FnOnce(&Path) -> Result<()> {
    move |dir| {
        fs::write(dir.join(name), "late edit\n")?;
        Ok(())
    }
}

#[tokio::test]
async fn late_edit_to_a_file_the_move_replaces_stops_the_whole_switch() -> Result<()> {
    let f = Fixture::new().await?;
    let index = f.index().await?;
    assert!(!f.follow_after(late("shared")).await?);
    assert_eq!(f.text("shared")?, "late edit\n");
    assert!(!f.tree.join("new.local").try_exists()?);
    assert_eq!(f.index().await?, index);
    Ok(())
}

#[tokio::test]
async fn late_edit_to_any_other_file_survives_the_switch() -> Result<()> {
    let f = Fixture::new().await?;
    assert!(f.follow_after(late("same")).await?);
    assert_eq!(f.text("same")?, "late edit\n");
    assert_eq!(f.text("shared")?, "two\n");
    assert_eq!(f.status().await?, " M same");
    Ok(())
}

#[tokio::test]
async fn edit_hidden_by_an_index_flag_is_found() -> Result<()> {
    let f = Fixture::new().await?;
    git(&f.tree, &["update-index", "--assume-unchanged", "shared"]).await?;
    fs::write(f.tree.join("shared"), "hidden\n")?;
    assert!(same(&f.tree, &["diff", "--quiet", "--"]).await?);
    assert!(!f.follow().await?);
    assert_eq!(f.text("shared")?, "hidden\n");
    Ok(())
}

#[tokio::test]
async fn ignored_file_in_the_way_is_never_overwritten() -> Result<()> {
    let f = Fixture::new().await?;
    fs::write(f.tree.join("new.local"), "private\n")?;
    assert!(!f.follow().await?);
    assert_eq!(f.text("new.local")?, "private\n");
    assert_eq!(f.text("shared")?, "one\n");
    // Once it is out of the way, the same move can be followed.
    fs::rename(f.tree.join("new.local"), f.tree.join("kept.local"))?;
    assert!(f.follow().await?);
    assert_eq!(f.text("new.local")?, "upstream\n");
    assert_eq!(f.text("kept.local")?, "private\n");
    Ok(())
}

#[tokio::test]
async fn staged_return_to_the_old_commit_after_following_is_kept() -> Result<()> {
    let f = Fixture::new().await?;
    assert!(f.follow().await?);
    assert_eq!(f.status().await?, "");
    git(&f.tree, &["read-tree", "-m", "-u", "HEAD", &f.before]).await?;
    let status = f.status().await?;
    assert!(status.contains("shared"));
    assert!(!f.follow().await?);
    assert_eq!(f.status().await?, status);
    assert_eq!(f.text("shared")?, "one\n");
    Ok(())
}

#[tokio::test]
async fn unfinished_operation_or_index_lock_defers_the_switch() -> Result<()> {
    let f = Fixture::new().await?;
    for name in ["MERGE_HEAD", "REVERT_HEAD", "index.lock"] {
        let file = f.admin.join(name);
        fs::write(&file, format!("{}\n", f.before))?;
        assert!(!f.follow().await?, "{name}");
        assert_eq!(f.text("shared")?, "one\n");
        fs::remove_file(file)?;
    }
    assert!(f.follow().await?);
    Ok(())
}
