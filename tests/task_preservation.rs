use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

struct Fixture {
    _root: tempfile::TempDir,
    jobs: Jobs,
    row: Value,
    tree: PathBuf,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let row = json!({
            "repo":"demo/session", "link_id":"link", "task_id":"task", "run_id":"run-7",
            "files":{"AGENT.md":"instructions", "code.txt":"base", "memory/old":"old"}
        });
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        let tree = root.path().join("jobs/workspace/tasks/task");
        Ok(Self {
            _root: root,
            jobs,
            row,
            tree,
        })
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .current_dir(&self.tree)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.tree)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .args(args)
            .output()?;
        ensure!(output.status.success(), "fixture Git operation failed");
        Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
    }

    async fn run(&self, op: &str) -> Result<Value> {
        self.jobs.worktree(op, &self.row).await
    }

    async fn upstream(&self, files: Value) -> Result<()> {
        let source = json!({"repo":self.row["repo"], "files":files});
        self.jobs.worktree("seed", &source).await?;
        Ok(())
    }
}

#[tokio::test]
async fn memory_commit_keeps_staged_delete_and_both_versions_of_unrelated_code() -> Result<()> {
    let f = Fixture::new().await?;
    f.git(&["rm", "AGENT.md"])?;
    fs::write(f.tree.join("code.txt"), "staged")?;
    f.git(&["add", "code.txt"])?;
    fs::write(f.tree.join("code.txt"), "edited")?;
    fs::write(f.tree.join("memory/lesson"), "keep")?;
    fs::remove_file(f.tree.join("memory/old"))?;
    fs::create_dir(f.tree.join("knowledge"))?;
    fs::write(f.tree.join("knowledge/a [1]"), "fact")?;
    fs::write(f.tree.join("draft"), "private")?;
    let first = f.run("finish").await?;
    assert_eq!(
        f.git(&["log", "-1", "--format=%B"])?,
        "Memory from run run-7\n\nTico-Run: run-7"
    );
    assert_eq!(
        f.git(&["show", "--format=", "--name-only", "--no-renames", "HEAD"])?,
        "knowledge/a [1]\nmemory/lesson\nmemory/old"
    );
    assert_eq!(f.git(&["show", "HEAD:AGENT.md"])?, "instructions");
    assert_eq!(f.git(&["show", "HEAD:code.txt"])?, "base");
    assert_eq!(f.git(&["show", ":code.txt"])?, "staged");
    assert_eq!(fs::read_to_string(f.tree.join("code.txt"))?, "edited");
    assert_eq!(
        f.git(&["status", "--porcelain"])?,
        "D  AGENT.md\nMM code.txt\n?? draft"
    );
    assert_eq!(f.run("finish").await?["last_commit"], first["last_commit"]);
    Ok(())
}

#[tokio::test]
async fn staged_memory_deletion_never_commits_an_ignored_replacement() -> Result<()> {
    let f = Fixture::new().await?;
    let head = f.git(&["rev-parse", "HEAD"])?;
    f.git(&["rm", "--cached", "memory/old"])?;
    fs::write(f.tree.join(".gitignore"), "memory/old\n")?;
    fs::write(f.tree.join("memory/old"), "ignored draft")?;
    fs::write(f.tree.join("memory/new"), "new note")?;
    let status = [
        "status",
        "--porcelain",
        "--ignored",
        "--untracked-files=all",
    ];
    let before = f.git(&status)?;
    assert!(before.contains("!! memory/old"));
    let error = f.run("finish").await.unwrap_err();
    assert!(error.to_string().contains("deletion has a replacement"));
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, head);
    assert_eq!(f.git(&status)?, before);
    assert_eq!(
        fs::read_to_string(f.tree.join("memory/old"))?,
        "ignored draft"
    );

    fs::rename(f.tree.join("memory/old"), f.tree.join("draft"))?;
    f.run("finish").await?;
    assert_eq!(
        f.git(&["ls-tree", "-r", "--name-only", "HEAD", "memory"])?,
        "memory/new"
    );
    assert_eq!(fs::read_to_string(f.tree.join("draft"))?, "ignored draft");
    Ok(())
}

#[tokio::test]
async fn stateless_and_ambiguous_memory_leave_the_index_alone() -> Result<()> {
    let mut f = Fixture::new().await?;
    let start = f.git(&["rev-parse", "HEAD"])?;
    fs::write(f.tree.join("memory/lesson"), "draft")?;
    f.row["commit_memory"] = json!(false);
    f.run("finish").await?;
    assert_eq!(f.git(&["status", "--porcelain"])?, "?? memory/lesson");
    f.git(&["add", "memory/lesson"])?;
    fs::write(f.tree.join("memory/lesson"), "later")?;
    f.row["commit_memory"] = json!(true);
    assert!(f.run("finish").await.is_err());
    assert_eq!(f.git(&["show", ":memory/lesson"])?, "draft");
    assert_eq!(fs::read_to_string(f.tree.join("memory/lesson"))?, "later");
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, start);
    Ok(())
}

#[tokio::test]
async fn memory_preflight_rejects_unsafe_paths_before_staging_any_files() -> Result<()> {
    let f = Fixture::new().await?;
    fs::write(f.tree.join("memory/lesson"), "draft")?;
    fs::write(f.tree.join("memory/.env"), "synthetic fixture")?;
    let before = f.git(&["status", "--porcelain"])?;
    assert!(f.run("finish").await.is_err());
    assert_eq!(before, f.git(&["status", "--porcelain"])?);
    Ok(())
}

#[tokio::test]
async fn dirty_catch_up_preserves_work_and_includes_both_histories() -> Result<()> {
    let f = Fixture::new().await?;
    fs::write(f.tree.join("code.txt"), "unrelated")?;
    fs::write(f.tree.join("memory/lesson"), "lesson")?;
    let memory = f.run("finish").await?["last_commit"].clone();
    f.upstream(json!({"other":"from source"})).await?;
    f.run("catch_up").await?;
    assert_eq!(f.git(&["rev-parse", "HEAD^1"])?, memory);
    assert_eq!(f.git(&["show", "HEAD^2:other"])?, "from source");
    assert_eq!(fs::read_to_string(f.tree.join("other"))?, "from source");
    assert_eq!(fs::read_to_string(f.tree.join("code.txt"))?, "unrelated");
    assert_eq!(f.git(&["status", "--porcelain"])?, " M code.txt");
    assert_eq!(f.git(&["stash", "list"])?, "");
    Ok(())
}

#[tokio::test]
async fn a_merge_conflict_leaves_the_active_checkout_and_index_usable() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"code.txt":"task commit"});
    let tip = f.run("commit").await?["last_commit"].clone();
    f.upstream(json!({"code.txt":"source commit"})).await?;
    fs::write(f.tree.join("AGENT.md"), "still editing")?;
    assert!(f.run("catch_up").await.is_err());
    let kept = f.run("inspect").await?;
    assert_eq!(kept["last_commit"], tip);
    assert_eq!(kept["merge_in_progress"], false);
    assert_eq!(kept["unmerged_paths"], 0);
    assert_eq!(f.git(&["show", ":code.txt"])?, "task commit");
    assert_eq!(fs::read_to_string(f.tree.join("code.txt"))?, "task commit");
    assert_eq!(
        fs::read_to_string(f.tree.join("AGENT.md"))?,
        "still editing"
    );
    Ok(())
}

#[tokio::test]
async fn staged_paths_and_ignored_collisions_block_catch_up() -> Result<()> {
    let f = Fixture::new().await?;
    let head = f.git(&["rev-parse", "HEAD"])?;
    fs::write(f.tree.join("code.txt"), "staged")?;
    f.git(&["add", "code.txt"])?;
    fs::write(f.tree.join("code.txt"), "edit")?;
    fs::write(f.tree.join(".gitignore"), "local\n")?;
    fs::write(f.tree.join("local"), "ignored draft")?;
    f.upstream(json!({"other":"source", "local":"tracked"}))
        .await?;
    let problem = f.run("catch_up").await.unwrap_err().to_string();
    assert!(problem.contains("staged") && problem.contains("code.txt"));
    assert_eq!(f.git(&["show", ":code.txt"])?, "staged");
    f.git(&["restore", "--staged", "code.txt"])?;
    assert!(f.run("catch_up").await.is_err());
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, head);
    assert_eq!(fs::read_to_string(f.tree.join("local"))?, "ignored draft");
    assert_eq!(fs::read_to_string(f.tree.join("code.txt"))?, "edit");
    assert!(!f.tree.join("other").exists());
    Ok(())
}
