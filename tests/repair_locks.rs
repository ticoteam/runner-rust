//! Explicit repair of a base whose Git configuration no longer matches its
//! seal. Every repository and worktree lives in one disposable root.
use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    ensure!(output.status.success(), "fixture Git operation failed");
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

struct Fixture {
    temp: tempfile::TempDir,
    jobs: Jobs,
    row: Value,
    workspace: PathBuf,
    base: PathBuf,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let jobs = Jobs::new(temp.path())?;
        let workspace = temp.path().canonicalize()?.join("jobs/workspace");
        let base = workspace.join("repos/team__bot");
        let row = json!({"repo":"team/bot","task_id":"issue","files":{"AGENTS.md":"first"}});
        jobs.worktree("seed", &row).await?;
        assert_eq!(jobs.worktree("repair", &row).await?["state"], "cloned");
        Ok(Self {
            temp,
            jobs,
            row,
            workspace,
            base,
        })
    }

    async fn run(&self, op: &str) -> Result<Value> {
        self.jobs.worktree(op, &self.row).await
    }

    fn metadata(&self, name: &str) -> PathBuf {
        self.base.join(".git").join(name)
    }

    fn config(&self) -> Result<String> {
        Ok(fs::read_to_string(self.metadata("config"))?)
    }

    fn backups(&self) -> Result<usize> {
        let mut count = 0;
        for entry in fs::read_dir(self.base.join(".git"))? {
            let name = entry?.file_name();
            count += usize::from(name.to_string_lossy().starts_with("tico-config-backup-"));
        }
        Ok(count)
    }

    /// Repair must refuse and leave the configuration exactly as it was.
    async fn refused(&self, reason: &str) -> Result<()> {
        let before = self.config()?;
        let backups = self.backups()?;
        let refusal = self.run("repair").await.unwrap_err();
        assert!(refusal.to_string().contains(reason), "{refusal:#}");
        assert_eq!(self.config()?, before);
        assert_eq!(self.backups()?, backups);
        Ok(())
    }
}

#[tokio::test]
async fn sealed_settings_return_without_touching_refs_index_stash_or_worktrees() -> Result<()> {
    let f = Fixture::new().await?;
    f.run("add").await?;
    let task = f.workspace.join("tasks/issue");
    fs::write(task.join("draft"), "task work")?;
    git(&f.base, &["checkout", "-b", "bot-work"])?;
    fs::write(f.base.join("feature"), "unpublished")?;
    git(&f.base, &["add", "feature"])?;
    git(&f.base, &["commit", "-m", "bot work"])?;
    fs::write(f.base.join("feature"), "stashed")?;
    git(&f.base, &["stash"])?;
    fs::write(f.base.join("feature"), "staged")?;
    git(&f.base, &["add", "feature"])?;
    fs::write(f.base.join("feature"), "unstaged")?;
    fs::write(f.base.join("loose"), "untracked")?;
    let sealed = f.config()?;
    let refs = git(&f.base, &["show-ref"])?;
    let index = fs::read(f.metadata("index"))?;

    git(&f.base, &["config", "branch.main.remote", "missing"])?;
    let drifted = f.config()?;
    assert_ne!(sealed, drifted);
    // Only explicit repair may write the configuration.
    assert!(f.run("heal").await.is_err());
    assert!(f.run("sync").await.is_err());
    assert_eq!(f.config()?, drifted);

    let result = f.run("repair").await?;
    assert_eq!(result["state"], "present");
    let backup = result["config_backup"].as_str().unwrap();
    assert_eq!(fs::read_to_string(f.metadata(backup))?, drifted);
    assert_eq!(f.config()?, sealed);
    assert!(!f.metadata("config.lock").exists());
    assert_eq!(git(&f.base, &["show-ref"])?, refs);
    assert_eq!(fs::read(f.metadata("index"))?, index);
    assert_eq!(git(&f.base, &["show", "stash@{0}:feature"])?, "stashed");
    assert_eq!(git(&f.base, &["show", ":feature"])?, "staged");
    assert_eq!(fs::read_to_string(f.base.join("feature"))?, "unstaged");
    assert_eq!(fs::read_to_string(f.base.join("loose"))?, "untracked");
    assert_eq!(fs::read_to_string(task.join("draft"))?, "task work");
    assert_eq!(git(&task, &["branch", "--show-current"])?, "task/issue");
    assert_eq!(f.run("repair").await?, json!({"state":"present"}));
    assert_eq!(f.backups()?, 1);
    Ok(())
}

#[tokio::test]
async fn unreadable_formats_extensions_and_includes_are_left_byte_for_byte() -> Result<()> {
    let f = Fixture::new().await?;
    let sealed = f.config()?;
    let version = "repositoryformatversion = 0";
    assert!(sealed.contains(version));
    let unreadable = "cannot be read safely";
    let differs = "extensions differ";
    let mut cases = vec![
        (format!("{sealed}\n[broken\n"), unreadable),
        (sealed.replace(version, ""), unreadable),
        (
            sealed.replace(version, "repositoryformatversion = 2"),
            unreadable,
        ),
        (
            sealed.replace(version, "repositoryformatversion = 1"),
            differs,
        ),
        (format!("{sealed}[include]\n\tpath = other\n"), "includes"),
        (
            format!("{sealed}[includeIf \"gitdir:/\"]\n\tpath = other\n"),
            "includes",
        ),
    ];
    for extension in [
        "objectFormat = sha256",
        "refStorage = reftable",
        "worktreeConfig = true",
        "preciousObjects = true",
        "futureFormat = retained",
    ] {
        cases.push((format!("{sealed}[extensions]\n\t{extension}\n"), differs));
    }
    for (text, reason) in cases {
        fs::write(f.metadata("config"), text)?;
        f.refused(reason).await?;
        assert!(!f.metadata("config.lock").exists());
    }
    // The format is unknown once the file is gone, so nothing recreates it.
    fs::remove_file(f.metadata("config"))?;
    let refusal = f.run("repair").await.unwrap_err();
    assert!(refusal.to_string().contains("unsafe"));
    assert!(!f.metadata("config").exists());
    fs::write(f.metadata("config"), sealed)?;
    assert_eq!(f.run("repair").await?, json!({"state":"present"}));
    Ok(())
}

#[tokio::test]
async fn completed_owner_edits_are_never_discarded() -> Result<()> {
    let f = Fixture::new().await?;
    let sealed = f.config()?;
    // An added value of a managed key is as much an owner edit as a new key.
    for (key, value) in [
        ("owner.edit", "saved"),
        ("core.hooksPath", "elsewhere"),
        ("remote.origin.fetch", "+refs/notes/*:refs/notes/*"),
    ] {
        git(&f.base, &["config", "--add", key, value])?;
        git(&f.base, &["config", "branch.main.remote", "missing"])?;
        f.refused("outside the seal").await?;
        assert!(git(&f.base, &["config", "--get-all", key])?.contains(value));
        fs::write(f.metadata("config"), &sealed)?;
    }
    Ok(())
}

#[tokio::test]
async fn recent_and_old_locks_are_named_and_left_for_a_person() -> Result<()> {
    let f = Fixture::new().await?;
    let sealed = f.config()?;
    git(&f.base, &["config", "branch.main.remote", "missing"])?;
    for name in ["config.lock", "refs/heads/main.lock"] {
        let lock = f.metadata(name);
        fs::write(&lock, "pending")?;
        f.refused("retry when Git has finished").await?;
        fs::OpenOptions::new()
            .write(true)
            .open(&lock)?
            .set_modified(SystemTime::now() - Duration::from_secs(45 * 60))?;
        f.refused("45 minutes old").await?;
        f.refused(name).await?;
        assert_eq!(fs::read_to_string(&lock)?, "pending");
        fs::remove_file(lock)?;
    }
    assert!(f.run("repair").await?["config_backup"].is_string());
    assert_eq!(f.config()?, sealed);
    Ok(())
}

#[tokio::test]
async fn replacement_waits_for_the_config_lock_and_leaves_none_behind() -> Result<()> {
    let f = Fixture::new().await?;
    git(&f.base, &["rm", "AGENTS.md"])?;
    git(&f.base, &["commit", "-m", "local deletion"])?;
    let head = git(&f.base, &["rev-parse", "HEAD"])?;
    let lock = f.metadata("config.lock");
    fs::write(&lock, "pending")?;
    f.refused("config.lock").await?;
    assert_eq!(git(&f.base, &["rev-parse", "HEAD"])?, head);
    assert_eq!(fs::read_dir(f.workspace.join("repos"))?.count(), 1);
    assert_eq!(fs::read_to_string(&lock)?, "pending");
    fs::remove_file(&lock)?;

    let result = f.run("repair").await?;
    assert_eq!(result["state"], "replaced");
    let old = f
        .workspace
        .join("repos")
        .join(result["kept"].as_str().unwrap());
    assert_eq!(git(&old, &["rev-parse", "HEAD"])?, head);
    assert!(!old.join(".git/config.lock").exists());
    assert!(!lock.exists());
    git(&old, &["config", "owner.edit", "still writable"])?;
    assert_eq!(f.run("sync").await?["state"], "ready");
    Ok(())
}

#[tokio::test]
async fn adopted_origin_must_match_before_other_settings_are_restored() -> Result<()> {
    let f = Fixture::new().await?;
    let sealed = f.config()?;
    let seal = f.temp.path().join("jobs/metadata/team__bot/base");
    fs::remove_file(&seal)?;
    f.refused("unmanaged").await?;
    assert_eq!(f.run("adopt").await?["adopted"], true);
    let recorded = fs::read(&seal)?;

    fs::write(f.metadata("config"), format!("{sealed}\n[broken\n"))?;
    f.refused("cannot be read safely").await?;
    fs::write(f.metadata("config"), &sealed)?;
    git(&f.base, &["remote", "set-url", "origin", "elsewhere"])?;
    f.refused("adopted origin").await?;
    fs::write(f.metadata("config"), &sealed)?;
    git(&f.base, &["config", "branch.main.remote", "missing"])?;
    assert!(f.run("repair").await?["config_backup"].is_string());
    assert_eq!(f.config()?, sealed);
    assert_eq!(fs::read(seal)?, recorded);
    Ok(())
}
