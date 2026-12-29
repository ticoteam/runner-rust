//! Every source, mirror and lock belongs to one disposable private root.
use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, FileTimes, OpenOptions},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};
use tokio::time::{sleep, timeout};

const LIMIT: Duration = Duration::from_secs(20);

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
    state: PathBuf,
    source: PathBuf,
    mirror: PathBuf,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let jobs = Jobs::new(temp.path())?;
        let state = temp.path().canonicalize()?.join("jobs");
        let f = Self {
            jobs,
            source: state.join("sources/acme__web"),
            mirror: state.join("mirrors/acme__web"),
            state,
            temp,
        };
        f.seed("acme/web", "first").await?;
        f.refreshed().await?;
        Ok(f)
    }

    async fn seed(&self, repo: &str, value: &str) -> Result<()> {
        let row = json!({"repo":repo,"files":{"note":value}});
        self.jobs.worktree("seed", &row).await?;
        Ok(())
    }

    async fn refreshed(&self) -> Result<Value> {
        let row = self.jobs.refresh_mirror("acme/web").await?;
        assert_eq!(row["refreshed"], true);
        assert_eq!(self.tip()?, git(&self.source, &["rev-parse", "HEAD"])?);
        Ok(row)
    }

    async fn refused(&self, reason: &str) -> Result<()> {
        let error = self.jobs.refresh_mirror("acme/web").await.unwrap_err();
        let error = error.to_string();
        assert!(error.contains("needs attention"), "{error}");
        assert!(error.contains(reason), "{error}");
        assert!(self.mirror.is_dir());
        Ok(())
    }

    fn tip(&self) -> Result<String> {
        git(&self.mirror, &["rev-parse", "refs/heads/main"])
    }

    fn copies(&self) -> Result<usize> {
        Ok(fs::read_dir(self.state.join("mirrors"))?.count())
    }

    /// Git rejects a repository without its refs directory. Packing first
    /// keeps the published tips available for inspection.
    fn damage(&self) -> Result<()> {
        git(&self.mirror, &["pack-refs", "--all"])?;
        fs::remove_dir_all(self.mirror.join("refs"))?;
        Ok(())
    }

    fn hold(&self, repo: &str) -> Result<File> {
        let key = format!("{:x}", Sha256::digest(format!("repository:{repo}")));
        let file = OpenOptions::new()
            .write(true)
            .open(self.state.join(format!("locks/{key}.lock")))?;
        file.try_lock()?;
        Ok(file)
    }
}

fn old_lock(path: &Path) -> Result<()> {
    fs::write(path, "still owned")?;
    let old = SystemTime::now() - Duration::from_secs(3600);
    OpenOptions::new()
        .write(true)
        .open(path)?
        .set_times(FileTimes::new().set_modified(old))?;
    Ok(())
}

#[tokio::test]
async fn one_busy_repository_has_a_bounded_wait_and_does_not_block_another() -> Result<()> {
    let f = Fixture::new().await?;
    f.seed("acme/other", "other").await?;
    let held = f.hold("acme/web")?;
    let other = timeout(LIMIT, f.jobs.refresh_mirror("acme/other")).await??;
    assert_eq!(other["refreshed"], true);
    let busy = timeout(LIMIT, f.jobs.refresh_mirror("Acme/Web"))
        .await?
        .unwrap_err();
    assert!(busy.to_string().contains("resource busy"), "{busy}");
    assert!(busy.is::<std::fs::TryLockError>());
    // A holder that finishes within the wait does not fail the next caller.
    let (next, released) = tokio::join!(f.jobs.refresh_mirror("acme/web"), async {
        sleep(Duration::from_millis(100)).await;
        held.unlock()
    });
    released?;
    assert_eq!(next?["refreshed"], true);
    Ok(())
}

#[tokio::test]
async fn malformed_configuration_and_old_locks_are_reported_without_replacement() -> Result<()> {
    let f = Fixture::new().await?;
    let config = f.mirror.join("config");
    let original = fs::read(&config)?;
    fs::write(&config, "[broken\n")?;
    let config_lock = f.mirror.join("config.lock");
    old_lock(&config_lock)?;
    f.refused("minutes old").await?;
    assert_eq!(fs::read_to_string(&config_lock)?, "still owned");
    fs::remove_file(config_lock)?;
    f.refused("changed repository configuration").await?;
    assert_eq!(fs::read_to_string(&config)?, "[broken\n");
    assert_eq!(f.copies()?, 1);
    fs::write(&config, original)?;
    f.refreshed().await?;

    let before = f.tip()?;
    let lock = f.mirror.join("refs/heads/main.lock");
    fs::create_dir_all(lock.parent().unwrap())?;
    old_lock(&lock)?;
    f.seed("acme/web", "second").await?;
    f.refused("minutes old").await?;
    f.refused("main.lock").await?;
    assert_eq!(fs::read_to_string(&lock)?, "still owned");
    fs::write(&lock, "new owner")?;
    f.refused("retry when Git has finished").await?;
    assert_eq!(fs::read_to_string(&lock)?, "new owner");
    assert_eq!(f.tip()?, before);
    assert_eq!(f.copies()?, 1);
    fs::remove_file(lock)?;
    f.refreshed().await?;
    Ok(())
}

#[tokio::test]
async fn an_unreadable_published_mirror_is_preserved_before_one_rebuild() -> Result<()> {
    let f = Fixture::new().await?;
    let config = fs::read(f.mirror.join("config"))?;
    let seal = f.state.join("metadata/acme__web/mirror");
    let sealed = fs::read(&seal)?;
    let tip = f.tip()?;
    f.damage()?;
    let packed = fs::read(f.mirror.join("packed-refs"))?;
    let row = json!({"repo":"acme/web"});
    let result = f.jobs.worktree("sync", &row).await?;
    assert_eq!(result["state"], "ready");
    let kept = result["preserved_mirror"].as_str().unwrap();
    assert!(kept.starts_with("acme__web.broken-"));
    let kept = f.state.join("mirrors").join(kept);
    assert_eq!(fs::read(kept.join("packed-refs"))?, packed);
    assert_eq!(fs::read(kept.join("config"))?, config);
    assert!(!kept.join("refs").exists());
    assert_eq!(f.tip()?, tip);
    assert_eq!(fs::read(f.mirror.join("config"))?, config);
    assert_eq!(fs::read(seal)?, sealed);
    assert_eq!(f.copies()?, 2);
    assert!(f.refreshed().await?["preserved_mirror"].is_null());
    f.damage()?;
    f.refused("previous broken mirror").await?;
    assert_eq!(f.copies()?, 2);
    Ok(())
}

#[tokio::test]
async fn rebuild_refuses_registered_worktrees() -> Result<()> {
    let f = Fixture::new().await?;
    let task = f.temp.path().join("task");
    let path = task.to_str().unwrap();
    git(&f.mirror, &["worktree", "add", "--detach", path])?;
    fs::write(task.join("draft"), "unpublished")?;
    f.damage()?;
    f.refused("registered worktrees").await?;
    assert_eq!(fs::read_to_string(task.join("draft"))?, "unpublished");
    assert_eq!(f.copies()?, 1);
    Ok(())
}

#[tokio::test]
async fn rebuild_refuses_absolute_and_relative_object_users() -> Result<()> {
    let f = Fixture::new().await?;
    let user = f.state.join("workspace/repos/dependent");
    git(
        &f.state,
        &[
            "clone",
            "--shared",
            f.mirror.to_str().unwrap(),
            user.to_str().unwrap(),
        ],
    )?;
    f.damage()?;
    let absolute = f.mirror.join("objects");
    for target in [
        absolute.to_str().unwrap(),
        "../../../../../mirrors/acme__web/objects",
    ] {
        fs::write(user.join(".git/objects/info/alternates"), target)?;
        f.refused("uses this mirror's objects").await?;
        assert_eq!(f.copies()?, 1);
    }
    Ok(())
}

#[tokio::test]
async fn rebuild_refuses_unpublished_refs_and_a_different_source_tip() -> Result<()> {
    let f = Fixture::new().await?;
    let tip = f.tip()?;
    git(&f.mirror, &["update-ref", "refs/heads/bot-work", &tip])?;
    f.damage()?;
    f.refused("refs/heads/bot-work").await?;
    let file = f.mirror.join("packed-refs");
    let published: String = fs::read_to_string(&file)?
        .split_inclusive('\n')
        .filter(|line| !line.contains("bot-work"))
        .collect();
    fs::write(&file, &published)?;
    f.seed("acme/web", "second").await?;
    f.refused("refs/heads/main").await?;
    assert_eq!(fs::read_to_string(file)?, published);
    assert!(published.contains(&tip));
    assert_eq!(f.copies()?, 1);
    Ok(())
}

#[tokio::test]
async fn source_loss_uses_the_cache_but_rewritten_history_needs_attention() -> Result<()> {
    let f = Fixture::new().await?;
    let tip = f.tip()?;
    let away = f.temp.path().join("away");
    fs::rename(&f.source, &away)?;
    let cached = f.jobs.refresh_mirror("acme/web").await?;
    assert_eq!(cached["cached"], true);
    assert!(cached["refreshed"].is_null());
    assert!(cached["warning"].as_str().unwrap().contains("minutes old"));
    // Without a source, nothing proves a damaged mirror is disposable.
    let refs = f.mirror.join("refs");
    f.damage()?;
    f.refused("cannot read source refs").await?;
    fs::create_dir_all(refs.join("heads"))?;
    fs::rename(away, &f.source)?;
    git(
        &f.source,
        &["commit", "--amend", "--allow-empty", "-m", "rewritten"],
    )?;
    f.refused("left in place").await?;
    assert_eq!(f.tip()?, tip);
    assert_eq!(f.copies()?, 1);
    Ok(())
}
