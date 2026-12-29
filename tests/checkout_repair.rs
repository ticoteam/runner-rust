//! The source, mirror, base and task worktrees all live in one disposable root.
use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
    _temp: tempfile::TempDir,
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
        let row = json!({"repo":"team/bot","task_id":"issue","files":{"AGENT.md":"first"}});
        jobs.worktree("seed", &row).await?;
        assert_eq!(jobs.worktree("repair", &row).await?["state"], "cloned");
        Ok(Self {
            _temp: temp,
            jobs,
            row,
            workspace,
            base,
        })
    }

    async fn run(&self, op: &str) -> Result<Value> {
        self.jobs.worktree(op, &self.row).await
    }

    async fn seed(&self, files: Value) -> Result<()> {
        let mut input = self.row.clone();
        input["files"] = files;
        self.jobs.worktree("seed", &input).await?;
        Ok(())
    }

    fn head(&self) -> Result<String> {
        git(&self.base, &["rev-parse", "HEAD"])
    }

    fn wipe(&self) -> Result<String> {
        git(&self.base, &["rm", "AGENT.md"])?;
        git(&self.base, &["commit", "-m", "local deletion"])?;
        self.head()
    }

    fn unchanged(&self, head: &str) -> Result<()> {
        assert_eq!(self.head()?, head);
        assert!(!self.base.join("AGENT.md").exists());
        assert_eq!(fs::read_dir(self.workspace.join("repos"))?.count(), 1);
        Ok(())
    }
}

#[tokio::test]
async fn healed_tip_restores_instructions_without_overwriting_ignored_work() -> Result<()> {
    let f = Fixture::new().await?;
    f.seed(json!({"AGENT.md":null})).await?;
    f.run("sync").await?;
    let deleted = f.head()?;
    f.seed(json!({"AGENT.md":"restored","notes":"source"}))
        .await?;
    fs::create_dir_all(f.base.join(".git/info"))?;
    fs::write(f.base.join(".git/info/exclude"), "notes\n")?;
    fs::write(f.base.join("notes"), "local")?;
    assert!(f.run("heal").await.is_err());
    f.unchanged(&deleted)?;
    assert_eq!(fs::read_to_string(f.base.join("notes"))?, "local");
    fs::rename(f.base.join("notes"), f.base.join("draft"))?;
    assert_eq!(f.run("heal").await?["state"], "fast_forwarded");
    assert_eq!(f.head()?, git(&f.base, &["rev-parse", "@{u}"])?);
    assert_eq!(fs::read_to_string(f.base.join("AGENT.md"))?, "restored");
    assert_eq!(fs::read_to_string(f.base.join("draft"))?, "local");
    assert_eq!(f.run("repair").await?["state"], "present");
    Ok(())
}

#[tokio::test]
async fn replacement_keeps_the_local_commit_index_and_working_files() -> Result<()> {
    let f = Fixture::new().await?;
    let original = f.wipe()?;
    let refusal = f.run("heal").await.unwrap_err();
    assert!(refusal.to_string().contains("local commits"));
    f.unchanged(&original)?;
    fs::write(f.base.join("note"), "index")?;
    git(&f.base, &["add", "note"])?;
    fs::write(f.base.join("note"), "edited")?;
    fs::write(f.base.join("scratch"), "loose")?;
    let result = f.run("repair").await?;
    assert_eq!(result["state"], "replaced");
    let name = result["kept"].as_str().unwrap();
    assert!(name.starts_with("team__bot.set-aside-"));
    let old = f.workspace.join("repos").join(name);
    assert_eq!(git(&old, &["rev-parse", "HEAD"])?, original);
    assert_eq!(git(&old, &["show", ":note"])?, "index");
    assert_eq!(fs::read_to_string(old.join("note"))?, "edited");
    assert_eq!(fs::read_to_string(old.join("scratch"))?, "loose");
    assert_eq!(fs::read_to_string(f.base.join("AGENT.md"))?, "first");
    assert_eq!(f.head()?, git(&f.base, &["rev-parse", "@{u}"])?);
    assert_eq!(fs::read_dir(f.workspace.join("repos"))?.count(), 2);
    assert_eq!(f.run("sync").await?["state"], "ready");
    Ok(())
}

#[tokio::test]
async fn absent_source_instructions_do_not_move_or_advance_the_base() -> Result<()> {
    let f = Fixture::new().await?;
    let head = f.wipe()?;
    f.seed(json!({"AGENT.md":null,"note":"new"})).await?;
    let refusal = f.run("repair").await.unwrap_err();
    assert!(refusal.to_string().contains("no AGENTS.md either"));
    f.unchanged(&head)
}

#[tokio::test]
async fn absolute_and_relative_task_links_hold_the_base_until_the_tree_is_gone() -> Result<()> {
    let f = Fixture::new().await?;
    f.run("add").await?;
    let task = f.workspace.join("tasks/issue");
    fs::write(task.join("draft"), "unpublished")?;
    git(&task, &["add", "draft"])?;
    git(&task, &["commit", "-m", "task draft"])?;
    let saved = git(&task, &["rev-parse", "HEAD"])?;
    let head = f.wipe()?;
    let admin = f.base.join(".git/worktrees/issue/gitdir");
    for relative in [false, true] {
        if relative {
            fs::write(&admin, "../../../../../tasks/issue/.git\n")?;
        }
        let refusal = f.run("repair").await.unwrap_err();
        assert!(refusal.to_string().contains("tasks/issue"));
        f.unchanged(&head)?;
        assert_eq!(git(&f.base, &["rev-parse", "task/issue"])?, saved);
    }
    fs::remove_dir_all(task)?;
    assert_eq!(f.run("repair").await?["state"], "replaced");
    Ok(())
}

#[tokio::test]
async fn a_parked_session_keeps_its_archive_and_restores_after_refusal() -> Result<()> {
    let f = Fixture::new().await?;
    let result = f.run("session_open").await?;
    let path = f.workspace.join(result["workspace_path"].as_str().unwrap());
    fs::write(path.join("draft"), "parked")?;
    f.run("session_park").await?;
    let head = f.wipe()?;
    let refusal = f.run("repair").await.unwrap_err();
    assert!(refusal.to_string().contains("parked task"));
    f.unchanged(&head)?;
    f.run("session_open").await?;
    assert_eq!(fs::read_to_string(path.join("draft"))?, "parked");
    Ok(())
}

#[tokio::test]
async fn existing_session_survives_while_a_new_task_gets_no_upstream_before_leftovers() -> Result<()>
{
    let f = Fixture::new().await?;
    let active = f.run("session_open").await?;
    let path = f.workspace.join(active["workspace_path"].as_str().unwrap());
    let leftover = path.with_file_name("other");
    fs::create_dir(&leftover)?;
    fs::write(leftover.join("note"), "keep")?;
    git(&f.base, &["switch", "-c", "local-only"])?;
    assert_eq!(f.run("session_open").await?["branch"], "tico-session/issue");
    let row = json!({"repo":"team/bot","task_id":"other"});
    let refusal = f.jobs.worktree("session_open", &row).await.unwrap_err();
    assert!(refusal.to_string().contains("no upstream"));
    assert_eq!(fs::read_to_string(leftover.join("note"))?, "keep");
    git(&f.base, &["switch", "main"])?;
    git(&f.base, &["update-ref", "-d", "refs/remotes/origin/main"])?;
    let refusal = f.jobs.worktree("session_open", &row).await.unwrap_err();
    assert!(refusal.to_string().contains("no upstream"));
    git(&f.base, &["config", "branch.main.remote", "missing"])?;
    let refusal = f.jobs.worktree("session_open", &row).await.unwrap_err();
    assert!(refusal.to_string().contains("configuration"));
    Ok(())
}
