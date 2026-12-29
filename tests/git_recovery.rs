use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[path = "git_recovery/conflict_preservation.rs"]
mod conflict_preservation;

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    row: Value,
    tree: PathBuf,
    base: PathBuf,
    source: PathBuf,
    record: PathBuf,
}

fn git_bytes(dir: &Path, args: &[&str], code: i32) -> Result<Vec<u8>> {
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
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()?;
    ensure!(
        out.status.code() == Some(code),
        "unexpected git {} status",
        args[0]
    );
    Ok(out.stdout)
}

fn git_status(dir: &Path, args: &[&str], code: i32) -> Result<String> {
    Ok(String::from_utf8(git_bytes(dir, args, code)?)?
        .trim_end()
        .to_owned())
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    git_status(dir, args, 0)
}

impl Fixture {
    async fn new() -> Result<Self> {
        Self::with_files(json!({
            ".gitignore":"private/\ntarget/\n", "file":"start\n", "[file]":"start\n"
        }))
        .await
    }

    async fn with_files(files: Value) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let row = json!({
            "repo":"fixture/test", "task_id":"issue", "link_id":"link", "branch":"topic",
            "files":files
        });
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        let state = root.path().join("jobs");
        Ok(Self {
            root,
            jobs,
            row,
            tree: state.join("workspace/tasks/issue"),
            base: state.join("workspace/repos/fixture__test"),
            source: state.join("sources/fixture__test"),
            record: state.join("links/link.json"),
        })
    }

    async fn run(&self, op: &str) -> Result<Value> {
        self.jobs.worktree(op, &self.row).await
    }

    fn restart(&mut self, key: &str, value: Value) -> Result<()> {
        let mut saved: Value = serde_json::from_slice(&fs::read(&self.record)?)?;
        saved[key] = value;
        fs::write(&self.record, serde_json::to_vec(&saved)?)?;
        self.jobs = Jobs::new(self.root.path())?;
        Ok(())
    }

    async fn conflict(&mut self) -> Result<()> {
        self.row["files"] = json!({"[file]":"ours\n", "file":"ours\n"});
        self.run("commit").await?;
        self.row["files"] = json!({"[file]":"theirs\n", "file":"theirs\n"});
        self.run("seed").await?;
        self.run("refresh").await?;
        git_status(&self.tree, &["merge", "origin/main"], 1)?;
        let info = self.run("inspect").await?;
        assert_eq!(info["merge_in_progress"], true);
        assert_eq!(info["unmerged_paths"], 2);
        Ok(())
    }
}

#[tokio::test]
async fn resume_after_push_and_after_removal_with_no_duplicate_commits() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"file":"local"});
    let head = f.run("commit").await?["last_commit"].clone();
    f.run("backup").await?;
    f.restart("backup_head", Value::Null)?;
    assert_eq!(f.run("backup").await?["backup_head"], head);
    assert_eq!(git(&f.source, &["rev-parse", "wip/link"])?, head);
    f.run("remove").await?;
    f.restart("checkout_state", json!("removing"))?;
    assert_eq!(f.run("remove").await?["state"], "removed");
    git(&f.base, &["branch", "-D", "topic"])?;
    assert_eq!(f.run("restore").await?["last_commit"], head);
    f.restart("checkout_state", json!("initializing"))?;
    fs::write(f.tree.join("note"), "keep")?;
    assert!(f.run("restore").await.is_err());
    assert_eq!(fs::read_to_string(f.tree.join("note"))?, "keep");
    fs::remove_file(f.tree.join("note"))?;
    assert_eq!(f.run("restore").await?["state"], "present");
    Ok(())
}

#[tokio::test]
async fn independent_history_blocks_cleanup_until_a_merge_contains_both_tips() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"local":"one"});
    let local = f.run("commit").await?["last_commit"].clone();
    f.row["files"] = json!({"other":"two"});
    let other = f.run("seed").await?["revision"].clone();
    git(&f.source, &["branch", "wip/link"])?;
    assert!(f.run("remove").await.is_err());
    assert_eq!(f.run("inspect").await?["last_commit"], local);
    assert_eq!(git(&f.source, &["rev-parse", "wip/link"])?, other);
    git(&f.source, &["branch", "-D", "wip/link"])?;
    f.run("remove").await?;
    git(&f.source, &["branch", "topic"])?;
    assert!(f.run("restore").await.is_err());
    assert!(!f.tree.exists());
    git(&f.source, &["switch", "wip/link"])?;
    git(&f.source, &["merge", "--no-edit", "topic"])?;
    let merged = git(&f.source, &["rev-parse", "HEAD"])?;
    git(&f.source, &["switch", "main"])?;
    assert_eq!(f.run("restore").await?["last_commit"], merged);
    assert_eq!(fs::read_to_string(f.tree.join("local"))?, "one");
    assert_eq!(fs::read_to_string(f.tree.join("other"))?, "two");
    Ok(())
}

#[tokio::test]
async fn staged_and_unstaged_versions_survive_reopening_and_restore() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["task_closed"] = json!(true);
    f.row["still_closed"] = json!(false);
    let path = f.tree.join("file");
    fs::write(&path, "token=synthetic")?;
    git(&f.tree, &["add", "file"])?;
    fs::write(&path, "unstaged")?;
    assert!(f.run("remove").await.is_err());
    assert_eq!(git(&f.tree, &["show", ":file"])?, "token=synthetic");
    fs::write(&path, "staged")?;
    git(&f.tree, &["add", "file"])?;
    fs::write(&path, "unstaged")?;
    assert!(f.run("remove").await.is_err());
    let preserved = git(&f.source, &["rev-parse", "wip/link"])?;
    assert_eq!(git(&f.source, &["show", "wip/link^:file"])?, "staged");
    assert_eq!(fs::read_to_string(&path)?, "unstaged");
    f.row["still_closed"] = json!(true);
    f.run("remove").await?;
    assert_eq!(f.run("restore").await?["last_commit"], preserved);
    assert_eq!(fs::read_to_string(path)?, "unstaged");
    Ok(())
}

#[tokio::test]
async fn ignored_notes_and_intervening_folders_stay_local_and_separate() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.row["files"] = json!({"private/note":"first", "target/temp":"generated"});
    f.run("edit").await?;
    assert!(f.run("remove").await.is_err());
    f.row["detail"] = json!({"left_behind":true});
    let removed = f.run("remove").await?;
    let workspace = f.root.path().join("jobs/workspace");
    let first = workspace.join(removed["kept_folders"][0].as_str().unwrap());
    assert_eq!(fs::read_to_string(first.join("private/note"))?, "first");
    assert!(!first.join("target").exists());
    fs::create_dir_all(f.tree.join("nested/.git"))?;
    assert!(f.run("restore").await.is_err());
    fs::remove_dir(f.tree.join("nested/.git"))?;
    fs::write(f.tree.join("nested/note"), "second")?;
    let restored = f.run("restore").await?;
    let second = workspace.join(restored["kept_folders"][1].as_str().unwrap());
    assert_ne!(first, second);
    assert_eq!(fs::read_to_string(second.join("nested/note"))?, "second");
    assert_eq!(fs::read_to_string(first.join("private/note"))?, "first");
    assert!(!f.tree.join("private").exists());
    Ok(())
}

#[tokio::test]
async fn only_untouched_conflicts_are_aborted() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.conflict().await?;
    f.row["release"] = json!(true);
    assert!(f.run("remove").await.is_err());
    f.row["release"] = json!(false);
    let name = f.tree.join("[file]");
    let original = fs::read_to_string(&name)?;
    for edited in [
        original.replace('\n', "\r\n").into_bytes(),
        vec![0xff],
        b"manual\n".to_vec(),
    ] {
        fs::write(&name, &edited)?;
        assert!(f.run("remove").await.is_err());
        assert_eq!(fs::read(&name)?, edited);
        assert_eq!(f.run("inspect").await?["merge_in_progress"], true);
    }
    fs::write(&name, original)?;
    assert_eq!(f.run("remove").await?["state"], "removed");
    f.run("restore").await?;
    assert_eq!(fs::read_to_string(name)?, "ours\n");
    Ok(())
}

#[tokio::test]
async fn resolving_one_path_to_ours_keeps_the_entire_merge() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.conflict().await?;
    fs::write(f.tree.join("[file]"), "ours\n")?;
    git(&f.tree, &["--literal-pathspecs", "add", "--", "[file]"])?;
    assert!(f.run("remove").await.is_err());
    assert_eq!(f.run("inspect").await?["unmerged_paths"], 1);
    assert_eq!(fs::read_to_string(f.tree.join("[file]"))?, "ours\n");
    Ok(())
}

#[tokio::test]
async fn explicit_adoption_checks_origin_and_preserves_ignored_base_edits() -> Result<()> {
    let f = Fixture::new().await?;
    let seal = f.root.path().join("jobs/metadata/fixture__test/base");
    fs::remove_file(seal)?;
    let config = f.base.join(".git/config");
    let original = fs::read_to_string(&config)?;
    fs::write(&config, format!("{original}\n# unknown changes\n"))?;
    assert!(f.run("adopt").await.is_err());
    fs::write(&config, original)?;
    fs::create_dir(f.base.join("private"))?;
    fs::write(f.base.join("private/note"), "local")?;
    assert!(f.run("sync").await.is_err());
    assert_eq!(f.run("adopt").await?["adopted"], true);
    let synced = f.run("sync").await?;
    assert_eq!(synced["adopted"], true);
    assert_eq!(synced["state"], "kept");
    assert_eq!(fs::read_to_string(f.base.join("private/note"))?, "local");
    assert_eq!(f.run("inspect").await?["state"], "present");
    Ok(())
}

#[tokio::test]
async fn startup_publication_sends_one_committed_main_and_keeps_unsaved_changes() -> Result<()> {
    let f = Fixture::new().await?;
    let (stop, receiver) = tokio::sync::watch::channel(false);
    let row = json!({"bot":"ada","config":{"repo":"fixture/test"}});
    fs::write(f.base.join("file"), "ready to publish\n")?;
    git(&f.base, &["commit", "-am", "committed version"])?;
    fs::write(f.base.join("file"), "only on laptop\n")?;
    for reason in ["access_refused", "burst_guest"] {
        let mut refused = row.clone();
        refused[reason] = json!(true);
        assert!(
            f.jobs
                .publish_backlog(&json!([refused]), &receiver)
                .await
                .is_empty()
        );
    }
    let mut denied = row.clone();
    denied["access_refused"] = json!(true);
    let snapshot = json!({"assignments":[denied,row,row]});
    stop.send_replace(true);
    assert!(
        f.jobs
            .publish_backlog(&snapshot, &receiver)
            .await
            .is_empty()
    );
    assert_eq!(fs::read_to_string(f.source.join("file"))?, "start\n");
    stop.send_replace(false);
    assert_eq!(
        f.jobs.publish_backlog(&snapshot, &receiver).await,
        ["fixture/test"]
    );
    assert_eq!(
        fs::read_to_string(f.source.join("file"))?,
        "ready to publish\n"
    );
    assert_eq!(fs::read_to_string(f.base.join("file"))?, "only on laptop\n");

    // Independent commits on both sides must survive a refused fast-forward.
    git(&f.base, &["commit", "-am", "local"])?;
    fs::write(f.source.join("file"), "new source revision\n")?;
    git(&f.source, &["commit", "-am", "different source"])?;
    assert!(
        f.jobs
            .publish_backlog(&snapshot, &receiver)
            .await
            .is_empty()
    );
    assert_eq!(
        fs::read_to_string(f.source.join("file"))?,
        "new source revision\n"
    );
    assert_eq!(fs::read_to_string(f.base.join("file"))?, "only on laptop\n");
    Ok(())
}
