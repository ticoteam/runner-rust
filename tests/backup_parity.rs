//! Backup copies between disposable local repositories. A FIFO in place of a
//! loose ref stalls Git exactly where it would wait on an unresponsive peer.
#![cfg(unix)]
use anyhow::{Context, Result, bail, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    future::Future,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const PATIENT: Duration = Duration::from_secs(60);

fn git_try(dir: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_owned()))
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    git_try(dir, args)?.with_context(|| format!("fixture git {} failed", args[0]))
}

fn head_of(repo: &Path, branch: &str) -> Result<Option<String>> {
    let name = format!("refs/heads/{branch}");
    git_try(repo, &["rev-parse", "--verify", "-q", &name])
}

async fn soon<T>(what: &str, work: impl Future<Output = T>) -> Result<T> {
    timeout(PATIENT, work)
        .await
        .with_context(|| format!("timed out: {what}"))
}

struct Rig {
    root: tempfile::TempDir,
    jobs: Jobs,
}

/// One repository with one ready checkout, link and task branch.
struct Checkout {
    row: Value,
    link: String,
    tree: PathBuf,
    base: PathBuf,
    source: PathBuf,
    state: PathBuf,
    slug: String,
}

impl Rig {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        Ok(Self { root, jobs })
    }

    fn restart(&mut self) -> Result<()> {
        self.jobs = Jobs::new(self.root.path())?;
        Ok(())
    }

    async fn checkout(&self, name: &str) -> Result<Checkout> {
        let row = json!({
            "repo":format!("demo/{name}"), "task_id":name, "link_id":format!("link-{name}"),
            "branch":"topic", "files":{"file":"start\n"}
        });
        for op in ["seed", "sync", "add"] {
            self.jobs.worktree(op, &row).await?;
        }
        let state = self.root.path().canonicalize()?.join("jobs");
        let slug = format!("demo__{name}");
        Ok(Checkout {
            row,
            link: format!("link-{name}"),
            tree: state.join("workspace/tasks").join(name),
            base: state.join("workspace/repos").join(&slug),
            source: state.join("sources").join(&slug),
            state,
            slug,
        })
    }

    async fn run(&self, op: &str, at: &Checkout) -> Result<Value> {
        self.jobs.worktree(op, &at.row).await
    }

    async fn commit(&self, at: &Checkout, text: &str) -> Result<String> {
        let mut row = at.row.clone();
        row["files"] = json!({"file":text});
        let info = self.jobs.worktree("commit", &row).await?;
        Ok(info["last_commit"]
            .as_str()
            .context("missing commit")?
            .to_owned())
    }

    /// The heartbeat row, including copies no checkout operation has seen.
    fn report(&self, at: &Checkout) -> Result<Value> {
        let mut rows = self.jobs.heartbeat_worktrees();
        self.jobs.report_copies(&mut rows);
        rows.into_iter()
            .find(|row| row["link_id"] == at.link)
            .context("missing report")
    }
}

impl Checkout {
    fn wip(&self) -> String {
        format!("wip/{}", self.link)
    }

    fn copied(&self) -> Result<Option<String>> {
        head_of(&self.source, &self.wip())
    }

    fn record(&self, change: impl FnOnce(&mut Value)) -> Result<Value> {
        let file = self.state.join(format!("copies/{}.json", self.link));
        let mut record: Value = serde_json::from_slice(&fs::read(&file)?)?;
        change(&mut record);
        fs::write(file, serde_json::to_vec(&record)?)?;
        Ok(record)
    }

    /// Age the saved attempt instead of waiting for real time.
    fn rewind(&self, seconds: u64) -> Result<()> {
        let before = self.record(|_| ())?["at"].as_u64().context("no time")?;
        let at = before.checked_sub(seconds).context("time underflow")?;
        self.record(|record| record["at"] = json!(at))?;
        Ok(())
    }

    /// Publish the task branch at the source, optionally merging it to main.
    fn publish(&self, merge: bool) -> Result<()> {
        let base = self.base.to_str().context("path")?;
        git(&self.source, &["fetch", "-q", base, "topic:topic"])?;
        if merge {
            git(&self.source, &["merge", "-q", "--ff-only", "topic"])?;
        }
        Ok(())
    }

    fn wip_file(&self, suffix: &str) -> Result<PathBuf> {
        let folder = self.source.join(".git/refs/heads/wip");
        fs::create_dir_all(&folder)?;
        Ok(folder.join(format!("{}{suffix}", self.link)))
    }

    fn stall(&self) -> Result<PathBuf> {
        let fifo = self.wip_file("")?;
        let status = Command::new("mkfifo").arg(&fifo).status()?;
        ensure!(status.success(), "could not create fixture FIFO");
        Ok(fifo)
    }

    /// Replace the base configuration, optionally resealing it as managed.
    fn configure(&self, config: &[u8], reseal: bool) -> Result<()> {
        fs::write(self.base.join(".git/config"), config)?;
        if reseal {
            let seal = format!("\"{:x}\"", Sha256::digest(config));
            let metadata = self.state.join("metadata").join(&self.slug);
            fs::write(metadata.join("base"), seal)?;
        }
        Ok(())
    }
}

/// Opening a FIFO for writing without blocking succeeds only once Git waits
/// to read it. Keeping the returned handle leaves that read without an end.
async fn reached(fifo: &Path) -> Result<File> {
    soon("Git never reached the stalled repository", async {
        loop {
            let mut options = OpenOptions::new();
            options.write(true).custom_flags(libc::O_NONBLOCK);
            match options.open(fifo) {
                Ok(file) => return Ok(file),
                Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error.into()),
            }
        }
    })
    .await?
}

#[tokio::test]
async fn commits_are_copied_once_and_again_after_five_minutes() -> Result<()> {
    let mut rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    let mut copies = rig.jobs.backups();
    assert_eq!(copies.pass().await?, 0);
    let first = rig.commit(&at, "first").await?;
    assert_eq!(copies.pass().await?, 1);
    soon("first copy", copies.finish(&at.link)).await?;
    assert_eq!(at.copied()?, Some(first.clone()));
    assert_eq!(head_of(&at.source, "topic")?, None);
    let report = rig.report(&at)?;
    assert_eq!(report["backed_up"], first);
    assert_eq!(report["ahead"], 1);
    assert!(report.get("backup_error").is_none());

    let second = rig.commit(&at, "second").await?;
    at.rewind(200)?;
    assert_eq!(copies.pass().await?, 0);
    at.rewind(100)?;
    assert_eq!(copies.pass().await?, 1);
    soon("second copy", copies.finish(&at.link)).await?;
    assert_eq!(at.copied()?, Some(second.clone()));

    // The saved head prevents another copy after a restart at any age.
    drop(copies);
    rig.restart()?;
    at.rewind(7200)?;
    assert_eq!(rig.jobs.backups().pass().await?, 0);
    assert_eq!(rig.run("inspect", &at).await?["backup_head"], second);
    Ok(())
}

#[tokio::test]
async fn a_refused_copy_gives_a_reason_and_waits_an_hour_across_a_restart() -> Result<()> {
    let mut rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    let head = rig.commit(&at, "first").await?;
    // Another process owns the destination ref, so the source refuses it.
    let guard = at.wip_file(".lock")?;
    fs::write(&guard, "")?;
    let mut copies = rig.jobs.backups();
    assert_eq!(copies.pass().await?, 1);
    soon("refusal", copies.finish(&at.link)).await?;
    let reason = "Unpushed commits not backed up: Git push failed";
    assert_eq!(rig.report(&at)?["backup_error"], reason);
    assert!(rig.report(&at)?.get("backed_up").is_none());
    let info = rig.run("inspect", &at).await?;
    assert_eq!(info["state"], "present");
    assert_eq!(info["ahead"], 1);
    assert_eq!(git(&at.tree, &["rev-parse", "HEAD"])?, head);

    let newer = rig.commit(&at, "second").await?;
    fs::remove_file(guard)?;
    drop(copies);
    rig.restart()?;
    let mut copies = rig.jobs.backups();
    at.rewind(1800)?;
    assert_eq!(copies.pass().await?, 0);
    assert_eq!(rig.report(&at)?["backup_error"], reason);
    at.rewind(1800)?;
    assert_eq!(copies.pass().await?, 1);
    soon("retry", copies.finish(&at.link)).await?;
    assert_eq!(at.copied()?, Some(newer.clone()));
    let report = rig.report(&at)?;
    assert!(report.get("backup_error").is_none());
    assert_eq!(report["backed_up"], newer);
    // The recovered copy starts the ordinary interval.
    rig.commit(&at, "third").await?;
    assert_eq!(copies.pass().await?, 0);
    at.rewind(300)?;
    assert_eq!(copies.pass().await?, 1);
    soon("third copy", copies.finish(&at.link)).await?;
    Ok(())
}

#[tokio::test]
async fn publication_retires_an_earlier_copy_failure() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    rig.commit(&at, "first").await?;
    let guard = at.wip_file(".lock")?;
    fs::write(guard, "")?;
    assert!(rig.run("backup", &at).await.is_err());
    assert!(rig.report(&at)?["backup_error"].is_string());
    at.publish(false)?;
    rig.run("sync", &at).await?;
    assert_eq!(rig.jobs.backups().pass().await?, 0);
    assert!(rig.report(&at)?.get("backup_error").is_none());
    assert_eq!(at.copied()?, None);
    Ok(())
}

#[tokio::test]
async fn a_copy_replaces_only_its_own_previous_history() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    let first = rig.commit(&at, "first").await?;
    let mut elsewhere = at.row.clone();
    elsewhere["files"] = json!({"other":"another writer"});
    rig.jobs.worktree("seed", &elsewhere).await?;
    git(&at.source, &["branch", &at.wip()])?;
    let other = at.copied()?.context("missing other work")?;
    let error = rig.run("backup", &at).await.unwrap_err();
    assert!(error.to_string().contains("holds other work"), "{error}");
    assert_eq!(at.copied()?, Some(other.clone()));

    // The same commit may be replaced once it is this runner's last copy.
    at.record(|record| record["head"] = json!(other))?;
    rig.run("backup", &at).await?;
    assert_eq!(at.copied()?, Some(first.clone()));
    git(&at.tree, &["commit", "-q", "--amend", "-m", "rewritten"])?;
    let amended = git(&at.tree, &["rev-parse", "HEAD"])?;
    assert_ne!(amended, first);
    rig.run("backup", &at).await?;
    assert_eq!(at.copied()?, Some(amended));
    let next = rig.commit(&at, "next").await?;
    assert_eq!(rig.run("backup", &at).await?["backup_head"], next);
    assert_eq!(at.copied()?, Some(next));
    Ok(())
}

#[tokio::test]
async fn redirected_origins_receive_no_copy() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    let head = rig.commit(&at, "first").await?;
    let other = rig.root.path().join("other");
    fs::create_dir(&other)?;
    git(&other, &["init", "-q", "--bare"])?;
    let other_path = other.to_str().context("path")?;
    let source = at.source.to_str().context("path")?;
    let mirror = git(&at.base, &["remote", "get-url", "origin"])?;
    let original = fs::read(at.base.join(".git/config"))?;
    let rewrite = format!("url.{other_path}.insteadOf");
    let push_rewrite = format!("url.{other_path}.pushInsteadOf");
    let changes: [&[&[&str]]; 5] = [
        &[&["config", "remote.origin.pushurl", other_path]],
        &[
            &["config", "remote.origin.pushurl", &mirror],
            &["config", "--add", "remote.origin.pushurl", other_path],
        ],
        &[&["config", &rewrite, source]],
        &[&["config", &push_rewrite, source]],
        &[&["remote", "set-url", "origin", other_path]],
    ];
    for commands in changes {
        for command in commands {
            git(&at.base, command)?;
        }
        let changed = fs::read(at.base.join(".git/config"))?;
        assert_ne!(changed, original);
        // The seal catches an outside edit. Resolved addresses still protect
        // a configuration that was accepted by mistake.
        for reseal in [false, true] {
            at.configure(&changed, reseal)?;
            let error = rig.run("backup", &at).await.unwrap_err();
            assert!(
                error.to_string().contains("not this task's repository"),
                "{error}"
            );
            assert_eq!(head_of(&other, &at.wip())?, None);
            assert_eq!(at.copied()?, None);
        }
        at.configure(&original, true)?;
    }
    let shown = rig.report(&at)?["backup_error"].to_string();
    assert!(shown.contains("nothing pushed") && !shown.contains(other_path));
    assert_eq!(rig.run("backup", &at).await?["backup_head"], head);
    assert_eq!(at.copied()?, Some(head));
    assert_eq!(head_of(&other, &at.wip())?, None);
    Ok(())
}

#[tokio::test]
async fn a_fetched_copy_does_not_count_as_publication() -> Result<()> {
    let rig = Rig::new()?;
    let mut at = rig.checkout("one").await?;
    let head = rig.commit(&at, "first").await?;
    rig.run("backup", &at).await?;
    rig.run("sync", &at).await?;
    let tracking = format!("refs/remotes/origin/{}", at.wip());
    assert_eq!(git(&at.base, &["rev-parse", &tracking])?, head);
    assert_eq!(rig.run("inspect", &at).await?["ahead"], 1);
    at.row["release"] = json!(true);
    let kept = rig.run("remove", &at).await.unwrap_err();
    assert!(kept.to_string().contains("unpublished commits"), "{kept}");
    assert!(at.tree.exists());
    Ok(())
}

#[tokio::test]
async fn a_stalled_copy_leaves_inspection_and_removal_available() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    rig.commit(&at, "first").await?;
    at.publish(true)?;
    rig.run("sync", &at).await?;
    let fifo = at.stall()?;
    let mut copying = Box::pin(rig.run("backup", &at));
    let _held = tokio::select! {
        result = &mut copying => bail!("copy ended early: {}", result.is_ok()),
        held = reached(&fifo) => held?,
    };
    let info = soon("inspection", rig.run("inspect", &at)).await??;
    assert_eq!(info["state"], "present");
    let removed = soon("removal", rig.run("remove", &at)).await??;
    assert_eq!(removed["state"], "removed");
    assert!(!at.tree.exists());
    let pending = timeout(Duration::from_millis(100), &mut copying).await;
    assert!(pending.is_err(), "the stalled copy ended");
    Ok(())
}

#[tokio::test]
async fn passes_and_reports_continue_beside_one_stalled_copy() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    let head = rig.commit(&at, "first").await?;
    let fifo = at.stall()?;
    let mut copies = rig.jobs.backups();
    assert_eq!(soon("first pass", copies.pass()).await??, 1);
    let held = reached(&fifo).await?;
    assert_eq!(soon("second pass", copies.pass()).await??, 0);
    assert_eq!(copies.running(), 1);
    let report = rig.report(&at)?;
    assert_eq!(report["state"], "present");
    assert_eq!(report["ahead"], 1);
    assert_eq!(report["last_commit"], head);
    // A second owner cannot start a duplicate while the first holds the link.
    let mut second = rig.jobs.backups();
    second.pass().await?;
    soon("duplicate", second.finish(&at.link)).await?;
    assert_eq!(copies.running(), 1);
    assert!(rig.report(&at)?.get("backup_error").is_none());
    // Dropping the owner ends its Git processes and releases the link.
    drop(copies);
    drop(held);
    fs::remove_file(fifo)?;
    let copied = soon("copy after stop", rig.run("backup", &at)).await??;
    assert_eq!(copied["backup_head"], head);
    Ok(())
}

#[tokio::test]
async fn one_stalled_repository_does_not_delay_another() -> Result<()> {
    let rig = Rig::new()?;
    let stalled = rig.checkout("a-stalled").await?;
    let healthy = rig.checkout("b-healthy").await?;
    rig.commit(&stalled, "first").await?;
    let head = rig.commit(&healthy, "second").await?;
    let fifo = stalled.stall()?;
    let mut copies = rig.jobs.backups();
    assert_eq!(soon("pass", copies.pass()).await??, 2);
    let _held = reached(&fifo).await?;
    soon("healthy copy", copies.finish(&healthy.link)).await?;
    assert_eq!(healthy.copied()?, Some(head));
    assert_eq!(copies.running(), 1);
    Ok(())
}

#[tokio::test]
async fn a_queued_copy_lands_after_stalled_ones_reach_their_deadline() -> Result<()> {
    let rig = Rig::new()?;
    let mut stalled = Vec::new();
    // One more than the eight slots, all sorted ahead of the healthy link.
    for n in 1..=9 {
        let at = rig.checkout(&format!("a{n}")).await?;
        rig.commit(&at, "first").await?;
        let fifo = at.stall()?;
        stalled.push((at, fifo));
    }
    let healthy = rig.checkout("healthy").await?;
    let head = rig.commit(&healthy, "first").await?;
    let mut copies = rig.jobs.backups().with_deadline(Duration::from_secs(5));
    assert_eq!(soon("pass", copies.pass()).await??, 10);
    soon("healthy copy", copies.finish(&healthy.link)).await?;
    assert_eq!(healthy.copied()?, Some(head));
    for (at, _) in &stalled {
        soon("deadline", copies.finish(&at.link)).await?;
    }
    let (at, fifo) = &stalled[0];
    let shown = rig.report(at)?["backup_error"].to_string();
    assert!(shown.contains("did not answer within 5 s"), "{shown}");
    assert_eq!(at.record(|_| ())?["timed_out"], true);
    // Running out of time earns the short delay, not the hour after refusal.
    fs::remove_file(fifo)?;
    at.rewind(200)?;
    assert_eq!(copies.pass().await?, 0);
    at.rewind(100)?;
    assert_eq!(copies.pass().await?, 1);
    soon("retry", copies.finish(&at.link)).await?;
    assert!(at.copied()?.is_some());
    assert!(rig.report(at)?.get("backup_error").is_none());
    Ok(())
}

#[tokio::test]
async fn a_copy_remains_after_publication_and_checkout_removal() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("one").await?;
    let head = rig.commit(&at, "first").await?;
    rig.run("backup", &at).await?;
    at.publish(true)?;
    rig.run("sync", &at).await?;
    assert_eq!(rig.run("remove", &at).await?["state"], "removed");
    assert_eq!(at.copied()?, Some(head.clone()));
    assert_eq!(head_of(&at.source, "topic")?, Some(head));
    Ok(())
}

#[tokio::test]
async fn a_new_disk_restores_the_copy_ahead_of_the_task_branch() -> Result<()> {
    let old = Rig::new()?;
    let at = old.checkout("one").await?;
    at.publish(false)?;
    let head = old.commit(&at, "first").await?;
    old.run("backup", &at).await?;
    assert_ne!(head_of(&at.source, "topic")?, Some(head.clone()));

    // Only the source and its own seal reach the new state directory.
    let root = tempfile::tempdir()?;
    let state = root.path().join("jobs");
    let metadata = Path::new("metadata").join(&at.slug);
    fs::create_dir_all(state.join("sources"))?;
    fs::create_dir_all(state.join(&metadata))?;
    fs::rename(&at.source, state.join("sources").join(&at.slug))?;
    let seal = metadata.join("source");
    fs::copy(at.state.join(&seal), state.join(&seal))?;
    let jobs = Jobs::new(root.path())?;
    jobs.worktree("sync", &at.row).await?;
    let restored = jobs.worktree("restore", &at.row).await?;
    assert_eq!(restored["last_commit"], head);
    let file = state.join("workspace/tasks/one/file");
    assert_eq!(fs::read_to_string(file)?, "first");
    Ok(())
}

#[tokio::test]
async fn removal_saves_an_amended_commit_its_topic_refuses() -> Result<()> {
    let rig = Rig::new()?;
    let mut at = rig.checkout("amended").await?;
    let published = rig.commit(&at, "published\n").await?;
    let source = at.source.to_str().context("invalid source path")?;
    let push = ["push", "-q", source, "HEAD:refs/heads/topic"];
    git(&at.tree, &push)?;
    assert_eq!(head_of(&at.source, "topic")?.as_ref(), Some(&published));
    fs::write(at.tree.join("file"), "amended\n")?;
    git(
        &at.tree,
        &["commit", "-q", "-a", "--amend", "-m", "amended"],
    )?;
    let amended = git(&at.tree, &["rev-parse", "HEAD"])?;
    assert_ne!(
        git(&at.tree, &["merge-base", "HEAD", &published])?,
        published
    );
    // Real non-fast-forward refusal in the fixture. Removal itself goes
    // directly to the separate WIP ref.
    assert!(git_try(&at.tree, &push)?.is_none());
    assert!(at.copied()?.is_none());
    let list = [
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/heads",
    ];
    let before = git(&at.source, &list)?;
    at.row["task_closed"] = json!(true);
    at.row["left_behind"] = json!(true);
    soon("left-behind removal", rig.run("remove", &at)).await??;
    assert!(!at.tree.try_exists()?);
    assert_eq!(at.copied()?.as_ref(), Some(&amended));
    let copy = format!("refs/heads/{} {amended}", at.wip());
    let after = git(&at.source, &list)?;
    assert_eq!(
        after
            .lines()
            .filter(|line| *line != copy)
            .collect::<Vec<_>>(),
        before.lines().collect::<Vec<_>>()
    );
    let recovered = rig.root.path().join("recovered");
    git(
        rig.root.path(),
        &[
            "clone",
            "--no-local",
            "--single-branch",
            "--branch",
            &at.wip(),
            source,
            "recovered",
        ],
    )?;
    assert_eq!(git(&recovered, &["rev-parse", "HEAD"])?, amended);
    assert_eq!(fs::read(recovered.join("file"))?, b"amended\n");
    Ok(())
}

const LOCAL_WORK: [(&str, &[u8]); 4] = [
    ("file", b"start\nlocal edit"),
    ("draft.bin", b"draft\0\xff\r\nend"),
    ("notes.private", b"tried \xfe twice\r\n"),
    ("generated/report.bin", b"\0\x01report"),
];

fn leave_local_work(at: &Checkout) -> Result<String> {
    fs::write(at.tree.join(".gitignore"), "*.private\n/generated/\n")?;
    git(&at.tree, &["add", ".gitignore"])?;
    git(&at.tree, &["commit", "-q", "-m", "ignore local files"])?;
    fs::create_dir(at.tree.join("generated"))?;
    for (name, bytes) in LOCAL_WORK {
        fs::write(at.tree.join(name), bytes)?;
    }
    for name in ["notes.private", "generated/report.bin"] {
        git(&at.tree, &["check-ignore", "-q", name])?;
    }
    git(&at.tree, &["rev-parse", "HEAD"])
}

fn check_local_work(at: &Checkout) -> Result<()> {
    for (name, bytes) in LOCAL_WORK {
        assert_eq!(fs::read(at.tree.join(name))?, bytes, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn refused_save_keeps_left_behind_drafts_and_ignored_files() -> Result<()> {
    let rig = Rig::new()?;
    let mut at = rig.checkout("refused-save").await?;
    let head = leave_local_work(&at)?;
    // Build the sibling in the base so it is available to the ancestry check.
    let other = git(
        &at.base,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-m",
            "other work",
        ],
    )?;
    let wip = at.wip();
    for branch in ["topic", wip.as_str()] {
        git(
            &at.base,
            &[
                "push",
                at.source.to_str().context("invalid source path")?,
                &format!("{other}:refs/heads/{branch}"),
            ],
        )?;
    }
    at.row["task_closed"] = json!(true);
    at.row["left_behind"] = json!(true);
    let error = soon("refused removal", rig.run("remove", &at))
        .await?
        .expect_err("conflicting WIP");
    ensure!(
        format!("{error:#}").contains("holds other work"),
        "wrong refusal: {error:#}"
    );
    check_local_work(&at)?;
    git(&at.tree, &["merge-base", "--is-ancestor", &head, "HEAD"])?;
    for branch in ["topic", wip.as_str()] {
        assert_eq!(head_of(&at.source, branch)?.as_ref(), Some(&other));
    }
    Ok(())
}

#[tokio::test]
async fn closed_task_on_its_own_machine_refuses_ignored_files() -> Result<()> {
    let rig = Rig::new()?;
    let mut at = rig.checkout("own-machine").await?;
    let head = leave_local_work(&at)?;
    let topic = head_of(&at.source, "topic")?;
    let copied = at.copied()?;
    at.row["task_closed"] = json!(true);
    let error = soon("own-machine removal", rig.run("remove", &at))
        .await?
        .expect_err("ignored files must block removal");
    ensure!(
        format!("{error:#}").contains("kept ignored files"),
        "wrong refusal: {error:#}"
    );
    check_local_work(&at)?;
    assert_eq!(git(&at.tree, &["rev-parse", "HEAD"])?, head);
    assert_eq!(head_of(&at.source, "topic")?, topic);
    assert_eq!(at.copied()?, copied);
    Ok(())
}

fn task_link(at: &Checkout) -> Value {
    let task = at.row["task_id"].as_str().unwrap();
    json!({"repo":at.row["repo"], "task_id":task, "link_id":at.link,
        "owner":"bot:ops","branch":"topic","path":format!("tasks/{task}")})
}

fn publish_topic(at: &Checkout, title: &str) -> Result<()> {
    git(&at.tree, &["commit", "-q", "--allow-empty", "-m", title])?;
    git(&at.tree, &["push", "-q", "origin", "HEAD:refs/heads/topic"])?;
    Ok(())
}

#[tokio::test]
async fn task_pushes_ignore_siblings_and_fetches() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("mine").await?;
    let link = task_link(&at);
    let attempt = json!({"task":{"id":"mine"},"bot":"ops","worktrees":[link,link]});
    let listed = json!({"worktrees":[link]});
    let since = chrono::Utc::now().timestamp();
    let pushes = |from| rig.jobs.task_pushes(&attempt, &listed, from);
    assert!(pushes(since).await.is_empty());

    let sibling = at.tree.with_file_name("sibling");
    git(
        &at.tree,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sibling",
            sibling.to_str().context("path")?,
            "HEAD",
        ],
    )?;
    git(
        &sibling,
        &["commit", "-q", "--allow-empty", "-m", "sibling work"],
    )?;
    let sibling_head = git(&sibling, &["rev-parse", "HEAD"])?;
    for branch in ["sibling", "main"] {
        git(
            &sibling,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")],
        )?;
        assert_eq!(
            git(
                &at.tree,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("refs/remotes/origin/{branch}")
                ]
            )?,
            sibling_head
        );
        assert!(pushes(since).await.is_empty());
    }

    let remote = git(&at.tree, &["remote", "get-url", "origin"])?;
    let other = rig.root.path().join("peer");
    git(
        rig.root.path(),
        &[
            "clone",
            "-q",
            "--branch",
            "main",
            &remote,
            other.to_str().context("path")?,
        ],
    )?;
    git(
        &other,
        &["commit", "-q", "--allow-empty", "-m", "other computer"],
    )?;
    git(&other, &["push", "-q", "origin", "HEAD:refs/heads/topic"])?;
    git(&at.tree, &["fetch", "-q", "origin"])?;
    let tracking = "refs/remotes/origin/topic";
    assert_eq!(
        git(&at.tree, &["rev-parse", tracking])?,
        git(&other, &["rev-parse", "HEAD"])?
    );
    assert!(pushes(since).await.is_empty());

    git(&at.tree, &["merge", "-q", "--ff-only", tracking])?;
    publish_topic(&at, "one")?;
    publish_topic(&at, "two")?;
    assert_eq!(
        pushes(since).await,
        [json!({"path":"tasks/mine","count":2})]
    );
    assert!(pushes(since + 3600).await.is_empty());
    Ok(())
}

#[tokio::test]
async fn task_pushes_require_matching_owner_task_and_registration() -> Result<()> {
    let rig = Rig::new()?;
    let at = rig.checkout("delta").await?;
    publish_topic(&at, "own")?;
    let link = task_link(&at);
    let attempt = json!({"task":{"id":"delta"},"bot":"ops"});
    let want = [json!({"path":"tasks/delta","count":1})];
    for (field, wrong) in [
        ("task_id", "other"),
        ("owner", "bot:ops2"),
        ("owner", "ops"),
        ("path", "../tasks/delta"),
        ("link_id", "other"),
        ("branch", "main"),
    ] {
        let mut bad = link.clone();
        bad[field] = json!(wrong);
        let listed = json!({"worktrees":[bad]});
        assert!(
            rig.jobs.task_pushes(&attempt, &listed, 0).await.is_empty(),
            "{field}"
        );
        let listed = json!({"worktrees":[bad,link,link]});
        assert_eq!(rig.jobs.task_pushes(&attempt, &listed, 0).await, want);
    }
    let claim = json!({"task":{"id":"delta"},"bot":"ops","worktrees":[{"path":"tasks/delta"}]});
    assert_eq!(rig.jobs.task_pushes(&claim, &Value::Null, 0).await, want);
    git(&at.tree, &["checkout", "-q", "--detach"])?;
    assert!(
        rig.jobs
            .task_pushes(&claim, &Value::Null, 0)
            .await
            .is_empty()
    );
    Ok(())
}
