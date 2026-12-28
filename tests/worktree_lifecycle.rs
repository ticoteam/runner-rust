use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    row: Value,
    tree: PathBuf,
    base: PathBuf,
    source: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args(args)
        .status()?;
    ensure!(status.success(), "fixture Git operation failed");
    Ok(())
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let row = json!({
            "repo":"demo/project", "task_id":"first", "link_id":"link", "branch":"topic",
            "files":{"tracked":"initial", ".gitignore":"private/\ntarget/\n"}
        });
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        let state = root.path().join("jobs");
        Ok(Self {
            root,
            jobs,
            row,
            tree: state.join("workspace/tasks/first"),
            base: state.join("workspace/repos/demo__project"),
            source: state.join("sources/demo__project"),
        })
    }

    async fn run(&self, op: &str) -> Result<Value> {
        self.jobs.worktree(op, &self.row).await
    }

    fn interrupt_removal(&mut self) -> Result<()> {
        let record = self.root.path().join("jobs/links/link.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&record)?)?;
        state["checkout_state"] = json!("removing");
        fs::write(record, serde_json::to_vec(&state)?)?;
        self.jobs = Jobs::new(self.root.path())?;
        Ok(())
    }
}

#[tokio::test]
async fn missing_checkout_recovery_spares_other_registrations_and_restores_the_local_tip()
-> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"tracked":"edited"});
    let saved = f.run("commit").await?["last_commit"].clone();
    let other = json!({"repo":"demo/project","task_id":"second","link_id":"two"});
    f.jobs.worktree("add", &other).await?;
    let registrations = f.base.join(".git/worktrees");
    fs::remove_dir_all(f.tree.with_file_name("second"))?;
    fs::remove_dir_all(&f.tree)?;
    assert_eq!(f.run("inspect").await?["state"], "missing");
    f.interrupt_removal()?;
    assert_eq!(f.run("remove").await?["state"], "removed");
    assert!(!registrations.join("first").exists());
    assert!(registrations.join("second/index").is_file());
    assert_eq!(f.run("restore").await?["last_commit"], saved);
    assert_eq!(fs::read_to_string(f.tree.join("tracked"))?, "edited");
    fs::remove_dir_all(&f.tree)?;
    assert_eq!(f.run("restore").await?["last_commit"], saved);
    assert!(registrations.join("second/index").is_file());
    Ok(())
}

#[tokio::test]
async fn missing_checkout_with_a_lock_or_staged_edits_is_kept() -> Result<()> {
    let mut f = Fixture::new().await?;
    let registration = f.base.join(".git/worktrees/first");
    git(&f.base, &["worktree", "lock", "first"])?;
    fs::write(f.tree.join("tracked"), "only staged copy")?;
    git(&f.tree, &["add", "tracked"])?;
    fs::remove_dir_all(&f.tree)?;
    f.interrupt_removal()?;
    assert!(f.run("remove").await.is_err());
    assert!(registration.join("locked").is_file());
    git(&f.base, &["worktree", "unlock", "first"])?;
    let index = fs::read(registration.join("index"))?;
    assert!(f.run("restore").await.is_err());
    assert!(f.run("remove").await.is_err());
    assert_eq!(fs::read(registration.join("index"))?, index);
    assert!(!f.tree.exists());
    Ok(())
}

#[tokio::test]
async fn interrupted_release_can_be_cancelled_without_losing_new_edits() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.interrupt_removal()?;
    fs::write(f.tree.join("tracked"), "new edits")?;
    let restored = f.run("restore").await?;
    assert_eq!(restored["state"], "present");
    assert_eq!(restored["dirty_files"], 1);
    f.row["release"] = json!(true);
    f.row["task_closed"] = json!(false);
    assert!(f.run("remove").await.is_err());
    assert_eq!(fs::read_to_string(f.tree.join("tracked"))?, "new edits");
    fs::write(f.tree.join("tracked"), "initial")?;
    f.row["files"] = json!({"private/note":"local"});
    let ignored = f.run("edit").await?;
    assert_eq!(ignored["dirty"], true);
    assert_eq!(ignored["dirty_files"], 0);
    assert!(f.run("remove").await.is_err());
    fs::remove_file(f.tree.join("private/note"))?;
    assert_eq!(f.run("remove").await?["state"], "removed");
    Ok(())
}

#[tokio::test]
async fn release_requires_publication_even_after_backup_and_a_stale_fetch() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"tracked":"edited"});
    let head = f.run("commit").await?["last_commit"].clone();
    f.row["release"] = json!(true);
    assert!(f.run("remove").await.is_err());
    assert!(f.run("inspect").await?["backup_head"].is_null());
    f.run("backup").await?;
    f.run("refresh").await?;
    assert_eq!(f.run("inspect").await?["ahead"], 1);
    assert!(f.run("remove").await.is_err());
    git(&f.source, &["branch", "topic", "wip/link"])?;
    f.run("refresh").await?;
    assert_eq!(f.run("inspect").await?["ahead"], 0);
    git(&f.source, &["branch", "-D", "topic"])?;
    assert!(f.run("remove").await.is_err());
    assert_eq!(f.run("inspect").await?["last_commit"], head);
    git(&f.source, &["branch", "topic", "wip/link"])?;
    assert_eq!(f.run("remove").await?["state"], "removed");
    Ok(())
}

#[tokio::test]
async fn published_patch_after_a_rebase_allows_release() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"tracked":"same edit"});
    let local = f.run("commit").await?["last_commit"].clone();
    f.row["files"] = json!({"unrelated":"different base"});
    f.run("seed").await?;
    f.row["files"] = json!({"tracked":"same edit"});
    let published = f.run("seed").await?["revision"].clone();
    assert_ne!(published, local);
    git(&f.source, &["branch", "topic"])?;
    f.run("refresh").await?;
    let info = f.run("inspect").await?;
    assert_eq!(info["ahead"], 1);
    assert_eq!(info["behind"], 2);
    f.row["release"] = json!(true);
    f.row["still_closed"] = json!(false);
    assert!(f.run("remove").await.is_err());
    f.row["still_closed"] = json!(true);
    let released = f.run("remove").await?;
    assert_eq!(released["state"], "removed");
    assert!(released["backup_head"].is_null());
    Ok(())
}
