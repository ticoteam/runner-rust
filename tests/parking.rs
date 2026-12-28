use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, UNIX_EPOCH},
};

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    workspace: PathBuf,
    base: PathBuf,
}

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let result = Command::new("git")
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
            "user.email=test@example.invalid",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    ensure!(result.status.success(), "fixture Git operation failed");
    Ok(String::from_utf8(result.stdout)?.trim_end().to_owned())
}

fn age(path: &Path, seconds: u64) -> Result<()> {
    fs::File::open(path)?.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))?;
    Ok(())
}

fn row(task: &str) -> Value {
    json!({"repo":"demo/parking", "task_id":task})
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let mut seed = row("seed");
        seed["files"] = json!({
            "tracked":"original", "delete":"delete me", ".gitignore":"notes/\ntarget/\nnode_modules/\n"
        });
        jobs.worktree("seed", &seed).await?;
        jobs.worktree("sync", &seed).await?;
        let workspace = root.path().canonicalize()?.join("jobs/workspace");
        let base = workspace.join("repos/demo__parking");
        Ok(Self {
            root,
            jobs,
            workspace,
            base,
        })
    }

    async fn open(&self, task: &str) -> Result<PathBuf> {
        let view = self.jobs.worktree("session_open", &row(task)).await?;
        assert_eq!(view["branch"], format!("tico-session/{task}"));
        assert_eq!(view["state"], "present");
        Ok(self
            .workspace
            .join(view["workspace_path"].as_str().unwrap()))
    }

    fn refs(&self) -> Result<String> {
        git(
            &self.base,
            &["for-each-ref", "--format=%(refname)", "refs/tico"],
        )
    }
}

#[tokio::test]
async fn cap_skips_active_tasks_and_preserves_both_versions_and_the_user_stash() -> Result<()> {
    let f = Fixture::new().await?;
    fs::write(f.base.join("user"), "untouched")?;
    git(&f.base, &["stash", "push", "-u"])?;
    let stash = git(&f.base, &["rev-parse", "refs/stash"])?;
    let active = f.open("active").await?;
    let dirty = f.open("dirty").await?;
    let newer = f.open("newer").await?;
    fs::write(dirty.join("draft"), "staged")?;
    git(&dirty, &["add", "draft"])?;
    git(&dirty, &["rm", "delete"])?;
    fs::write(dirty.join("draft"), "edited")?;
    fs::write(dirty.join("tracked"), "tracked edit")?;
    fs::write(dirty.join("loose [1]"), "loose")?;
    for (dir, value) in [("notes", "keep"), ("target", "discard")] {
        fs::create_dir(dirty.join(dir))?;
        fs::write(dirty.join(dir).join("file"), value)?;
    }
    let status = git(&dirty, &["status", "--porcelain"])?;
    for (i, path) in [&active, &dirty, &newer].into_iter().enumerate() {
        age(path, 1000 + i as u64)?;
    }
    let mut incoming = row("extra");
    incoming["session_cap"] = json!(3);
    incoming["active_tasks"] = json!(["active", "dirty", "newer"]);
    let err = f
        .jobs
        .worktree("session_open", &incoming)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no idle session"));
    incoming["active_tasks"] = json!(["active"]);
    f.jobs.worktree("session_open", &incoming).await?;
    assert!(active.is_dir() && newer.is_dir() && !dirty.exists());
    assert_eq!(f.refs()?, "refs/tico/session-wip/dirty");
    assert_eq!(
        git(
            &f.base,
            &["show", "refs/tico/session-wip/dirty^3:notes/file"]
        )?,
        "keep"
    );
    Jobs::new(f.root.path())?
        .worktree("session_open", &row("dirty"))
        .await?;
    assert_eq!(git(&dirty, &["status", "--porcelain"])?, status);
    assert_eq!(git(&dirty, &["show", ":draft"])?, "staged");
    for (file, expected) in [
        ("draft", "edited"),
        ("tracked", "tracked edit"),
        ("loose [1]", "loose"),
        ("notes/file", "keep"),
    ] {
        assert_eq!(fs::read_to_string(dirty.join(file))?, expected);
    }
    assert!(!dirty.join("target").exists() && !dirty.join("delete").exists());
    assert_eq!(git(&f.base, &["rev-parse", "refs/stash"])?, stash);
    assert!(f.refs()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn low_space_blocks_only_creation_and_empty_directories_do_not_count() -> Result<()> {
    let f = Fixture::new().await?;
    let live = f.open("live").await?;
    let parent = live.parent().unwrap();
    fs::create_dir(parent.join("empty"))?;
    let unrelated = parent.join(".evicted-live");
    fs::create_dir(&unrelated)?;
    fs::write(unrelated.join("draft"), "keep")?;
    let mut input = row("live");
    input["free_bytes"] = json!(4_u64 << 30);
    input["session_cap"] = json!(2);
    f.jobs.worktree("session_open", &input).await?;
    input["task_id"] = json!("empty");
    let err = f.jobs.worktree("session_open", &input).await.unwrap_err();
    assert!(err.to_string().contains("4.0 GB free"));
    assert!(git(&f.base, &["branch", "--list", "tico-session/empty"])?.is_empty());
    input["free_bytes"] = json!(5_u64 << 30);
    f.jobs.worktree("session_open", &input).await?;
    assert!(live.is_dir());
    assert_eq!(fs::read_to_string(unrelated.join("draft"))?, "keep");
    Ok(())
}

#[tokio::test]
async fn pruning_keeps_local_commits_edits_detached_heads_and_ignored_drafts() -> Result<()> {
    let f = Fixture::new().await?;
    let task = f.open("draft").await?;
    let input = row("draft");
    fs::create_dir(task.join("notes"))?;
    let draft = task.join("notes/plan");
    fs::write(&draft, "notes")?;
    assert!(f.jobs.worktree("session_prune", &input).await.is_err());
    assert_eq!(fs::read_to_string(&draft)?, "notes");
    fs::remove_file(draft)?;
    fs::write(task.join("tracked"), "edit")?;
    assert!(f.jobs.worktree("session_prune", &input).await.is_err());
    git(&task, &["commit", "-am", "unpublished"])?;
    assert!(f.jobs.worktree("session_prune", &input).await.is_err());
    git(&task, &["switch", "--detach", "origin/main"])?;
    assert!(f.jobs.worktree("session_prune", &input).await.is_err());
    assert!(task.is_dir());
    let built = f.open("built").await?;
    fs::create_dir(built.join("node_modules"))?;
    fs::write(built.join("node_modules/output"), "discard")?;
    f.jobs.worktree("session_prune", &row("built")).await?;
    assert!(!built.exists());
    assert!(git(&f.base, &["branch", "--list", "tico-session/built"])?.is_empty());
    assert!(f.open("built").await?.join("tracked").is_file());
    Ok(())
}

#[tokio::test]
async fn moved_session_needs_age_assignment_and_open_file_evidence() -> Result<()> {
    let f = Fixture::new().await?;
    let task = f.open("idle").await?;
    git(&task, &["commit", "--allow-empty", "-m", "local only"])?;
    let head = git(&task, &["rev-parse", "HEAD"])?;
    fs::write(task.join("new"), "work")?;
    let mut input = row("idle");
    input["assigned_here"] = json!(false);
    input["shared_here"] = json!(false);
    input["held_open"] = json!(false);
    assert!(f.jobs.worktree("session_moved", &input).await.is_err());
    let admin = PathBuf::from(git(&task, &["rev-parse", "--absolute-git-dir"])?);
    for path in [task.clone(), admin.join("index"), admin.join("logs/HEAD")] {
        age(&path, 1000)?;
    }
    for field in ["assigned_here", "shared_here", "held_open", "busy"] {
        input[field] = json!(true);
        assert!(f.jobs.worktree("session_moved", &input).await.is_err());
        input[field] = json!(false);
    }
    f.jobs.worktree("session_moved", &input).await?;
    assert!(!task.exists());
    f.open("idle").await?;
    assert_eq!(git(&task, &["rev-parse", "HEAD"])?, head);
    assert_eq!(fs::read_to_string(task.join("new"))?, "work");
    Ok(())
}

#[tokio::test]
async fn replacement_is_never_overwritten_and_recovery_does_not_replay() -> Result<()> {
    let f = Fixture::new().await?;
    let task = f.open("conflict").await?;
    let draft = task.join("notes/draft");
    fs::create_dir(task.join("notes"))?;
    fs::write(&draft, "saved draft")?;
    f.jobs.worktree("session_park", &row("conflict")).await?;
    git(
        &f.base,
        &[
            "worktree",
            "add",
            task.to_str().unwrap(),
            "tico-session/conflict",
        ],
    )?;
    fs::create_dir(task.join("notes"))?;
    fs::write(&draft, "replacement")?;
    f.open("conflict").await?;
    assert_eq!(fs::read_to_string(&draft)?, "replacement");
    fs::remove_file(&draft)?;
    f.open("conflict").await?;
    assert!(!draft.exists());
    assert_eq!(f.refs()?, "refs/tico/session-recovery/conflict");
    assert_eq!(
        git(
            &f.base,
            &["show", "refs/tico/session-recovery/conflict^3:notes/draft"]
        )?,
        "saved draft"
    );
    Ok(())
}
