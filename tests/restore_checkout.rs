//! What an explicit restore does with files found at a checkout's path. Every
//! repository, checkout and leftover here is synthetic and disposable.
use anyhow::{Result, ensure};
use runner_rust::{
    disk_cleanup::{DiskCleanup, Snapshot, Sweep},
    jobs::Jobs,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const OCCUPIED: &str = "Restore path already exists and is not a worktree: ";

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()?;
    ensure!(out.status.success(), "fixture git {} failed", args[0]);
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

fn put(dir: &Path, files: &[(&str, &str)]) -> Result<()> {
    for (name, body) in files {
        let file = dir.join(name);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, body)?;
    }
    Ok(())
}

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    row: Value,
    tree: PathBuf,
    base: PathBuf,
    head: Value,
}

impl Fixture {
    /// A checkout with one commit that exists only on its task branch.
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let mut row = json!({
            "repo":"demo/app", "task_id":"issue", "link_id":"link", "branch":"topic",
            "path":"tasks/issue/app", "files":{"tracked":"initial"}
        });
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        row["files"] = json!({"tracked":"task work"});
        let head = jobs.worktree("commit", &row).await?["last_commit"].clone();
        ensure!(head.is_string(), "missing fixture commit");
        let workspace = root.path().join("jobs/workspace");
        Ok(Self {
            jobs,
            row,
            tree: workspace.join("tasks/issue/app"),
            base: workspace.join("repos/demo__app"),
            head,
            root,
        })
    }

    /// Cleanup removed the checkout, then something wrote files at its path.
    async fn leftover(files: &[(&str, &str)]) -> Result<Self> {
        let f = Self::new().await?;
        assert_eq!(f.run("remove").await?["state"], "removed");
        assert!(!f.tree.exists());
        put(&f.tree, files)?;
        Ok(f)
    }

    async fn run(&self, op: &str) -> Result<Value> {
        self.jobs.worktree(op, &self.row).await
    }

    async fn refusal(&self) -> String {
        self.run("restore").await.unwrap_err().to_string()
    }

    fn holder(&self) -> PathBuf {
        self.tree.with_file_name(".left-behind")
    }

    fn kept(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.holder()) else {
            return vec![];
        };
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn only_kept(&self) -> PathBuf {
        let names = self.kept();
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].starts_with("app-"), "{names:?}");
        self.holder().join(&names[0])
    }

    fn assert_restored(&self, answer: &Value) -> Result<()> {
        assert_eq!(answer["state"], "present");
        assert_eq!(answer["last_commit"], self.head);
        assert_eq!(answer["dirty"], false);
        let branch = git(&self.tree, &["symbolic-ref", "--short", "HEAD"])?;
        assert_eq!(branch, "topic");
        assert_eq!(fs::read_to_string(self.tree.join("tracked"))?, "task work");
        Ok(())
    }
}

fn note(kept: &Path) -> String {
    let name = kept.file_name().unwrap().to_str().unwrap();
    format!("Kept earlier files in .left-behind/{name}")
}

#[tokio::test]
async fn reopening_moves_a_plain_folder_aside_whole_and_names_it() -> Result<()> {
    let log = "turn 1\n\0binary\u{1}tail";
    let f = Fixture::leftover(&[
        ("run.log", log),
        ("node_modules/left/index.js", "x"),
        ("web/node_modules/pad/index.js", "y"),
    ])
    .await?;
    #[cfg(unix)]
    for (target, link) in [("../left/index.js", "left"), ("/nonexistent", "gone")] {
        let bin = f.tree.join("node_modules/.bin");
        fs::create_dir_all(&bin)?;
        std::os::unix::fs::symlink(target, bin.join(link))?;
    }
    let restored = f.run("restore").await?;
    f.assert_restored(&restored)?;
    let kept = f.only_kept();
    assert_eq!(fs::read(kept.join("run.log"))?, log.as_bytes());
    assert!(kept.join("node_modules/left/index.js").is_file());
    assert!(kept.join("web/node_modules/pad/index.js").is_file());
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(kept.join("node_modules/.bin/gone"))?,
        Path::new("/nonexistent")
    );
    assert_eq!(restored["restore_source"], note(&kept));
    assert!(note(&kept).len() <= 100);
    Ok(())
}

#[tokio::test]
async fn a_dead_git_pointer_and_an_unsaved_edit_are_kept_byte_for_byte() -> Result<()> {
    let pointer = "gitdir: /nonexistent/worktree\n";
    let edit = "fn unsaved() {}\n";
    let files = [(".git", pointer), ("src/edited.rs", edit)];
    let f = Fixture::leftover(&files).await?;
    let restored = f.run("restore").await?;
    f.assert_restored(&restored)?;
    let kept = f.only_kept();
    assert_eq!(fs::read_to_string(kept.join(".git"))?, pointer);
    assert_eq!(fs::read_to_string(kept.join("src/edited.rs"))?, edit);
    assert_eq!(restored["restore_source"], note(&kept));
    Ok(())
}

#[tokio::test]
async fn a_blocked_move_leaves_every_file_in_place() -> Result<()> {
    let files = [("run.log", "kept\n"), ("node_modules/a.js", "x")];
    let f = Fixture::leftover(&files).await?;
    fs::write(f.holder(), "not a folder")?;
    let error = f.refusal().await;
    assert!(error.starts_with(OCCUPIED), "{error}");
    assert!(error.len() > OCCUPIED.len(), "{error}");
    assert_eq!(fs::read_to_string(f.tree.join("run.log"))?, "kept\n");
    assert!(f.tree.join("node_modules/a.js").is_file());
    assert!(!f.tree.join(".git").exists());
    assert_eq!(fs::read_to_string(f.holder())?, "not a folder");

    // The refusal is not sticky once the obstacle is gone.
    fs::remove_file(f.holder())?;
    f.assert_restored(&f.run("restore").await?)?;
    assert_eq!(fs::read_to_string(f.only_kept().join("run.log"))?, "kept\n");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_or_a_file_at_the_path_stays_as_it_is() -> Result<()> {
    let f = Fixture::leftover(&[]).await?;
    let elsewhere = f.root.path().join("elsewhere");
    put(&elsewhere, &[("keep.txt", "mine\n")])?;
    std::os::unix::fs::symlink(&elsewhere, &f.tree)?;
    assert!(f.run("restore").await.is_err());
    assert_eq!(fs::read_link(&f.tree)?, elsewhere);
    assert_eq!(fs::read_to_string(elsewhere.join("keep.txt"))?, "mine\n");
    fs::remove_file(&f.tree)?;
    fs::write(&f.tree, "a file\n")?;
    let error = f.refusal().await;
    assert_eq!(error, format!("{OCCUPIED}it is not a folder"));
    assert_eq!(fs::read_to_string(&f.tree)?, "a file\n");
    assert!(f.kept().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unrelated_working_repository_is_never_moved() -> Result<()> {
    let f = Fixture::leftover(&[("tracked", "other history\n")]).await?;
    git(&f.tree, &["init", "-q"])?;
    git(&f.tree, &["add", "tracked"])?;
    git(&f.tree, &["commit", "-qm", "unrelated"])?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    fs::write(f.tree.join("unsaved.txt"), "work\n")?;
    let error = f.refusal().await;
    assert!(error.starts_with(OCCUPIED), "{error}");
    assert!(error.contains("another Git checkout"), "{error}");
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);
    assert_eq!(fs::read_to_string(f.tree.join("unsaved.txt"))?, "work\n");
    assert!(f.kept().is_empty());
    Ok(())
}

#[tokio::test]
async fn repeating_a_finished_restore_keeps_the_checkout_and_the_same_note() -> Result<()> {
    let mut f = Fixture::leftover(&[("run.log", "kept\n")]).await?;
    let first = f.run("restore").await?;
    f.assert_restored(&first)?;
    // The caller never recorded the first answer, so it asks again.
    f.jobs = Jobs::new(f.root.path())?;
    let again = f.run("restore").await?;
    f.assert_restored(&again)?;
    let kept = f.only_kept();
    assert_eq!(again["restore_source"], note(&kept));
    assert_eq!(again["restore_source"], first["restore_source"]);
    assert_eq!(fs::read_to_string(kept.join("run.log"))?, "kept\n");
    Ok(())
}

/// Hold the task branch in another checkout so Git refuses to write this one
/// after the leftover has already moved.
async fn failed_after_move(f: &mut Fixture) -> Result<PathBuf> {
    let elsewhere = f.root.path().join("elsewhere");
    let path = elsewhere.to_str().unwrap();
    git(&f.base, &["worktree", "add", "-q", path, "topic"])?;
    assert!(f.run("restore").await.is_err());
    assert!(!f.tree.exists());
    let kept = f.only_kept();
    git(&f.base, &["worktree", "remove", path])?;
    f.jobs = Jobs::new(f.root.path())?;
    Ok(kept)
}

#[tokio::test]
async fn a_retry_after_a_failed_checkout_still_names_the_moved_folder() -> Result<()> {
    let mut f = Fixture::leftover(&[("run.log", "kept\n")]).await?;
    let kept = failed_after_move(&mut f).await?;
    assert_eq!(fs::read_to_string(kept.join("run.log"))?, "kept\n");
    let restored = f.run("restore").await?;
    f.assert_restored(&restored)?;
    assert_eq!(f.only_kept(), kept);
    assert_eq!(restored["restore_source"], note(&kept));
    Ok(())
}

#[tokio::test]
async fn files_written_between_attempts_get_their_own_kept_folder() -> Result<()> {
    let mut f = Fixture::leftover(&[("run.log", "first\n")]).await?;
    let first = failed_after_move(&mut f).await?;
    put(&f.tree, &[("run.log", "second\n")])?;
    let restored = f.run("restore").await?;
    f.assert_restored(&restored)?;
    assert_eq!(f.kept().len(), 2);
    let workspace = f.root.path().join("jobs/workspace");
    let second = workspace.join(restored["kept_folders"][1].as_str().unwrap());
    assert_ne!(first, second);
    assert_eq!(fs::read_to_string(first.join("run.log"))?, "first\n");
    assert_eq!(fs::read_to_string(second.join("run.log"))?, "second\n");
    assert_eq!(restored["restore_source"], note(&second));
    Ok(())
}

#[tokio::test]
async fn a_checkout_that_lost_its_git_file_is_kept_and_written_again() -> Result<()> {
    let f = Fixture::new().await?;
    fs::remove_file(f.tree.join(".git"))?;
    fs::write(f.tree.join("tracked"), "unsaved edit")?;
    let restored = f.run("restore").await?;
    f.assert_restored(&restored)?;
    let kept = f.only_kept();
    assert_eq!(fs::read_to_string(kept.join("tracked"))?, "unsaved edit");
    assert_eq!(restored["restore_source"], note(&kept));
    Ok(())
}

#[tokio::test]
async fn staged_edits_of_a_broken_checkout_block_the_move() -> Result<()> {
    let f = Fixture::new().await?;
    fs::write(f.tree.join("tracked"), "staged only")?;
    git(&f.tree, &["add", "tracked"])?;
    let registration = f.base.join(".git/worktrees/app");
    let index = fs::read(registration.join("index"))?;
    fs::remove_file(f.tree.join(".git"))?;
    fs::write(f.tree.join("tracked"), "later edit")?;
    let error = f.refusal().await;
    assert_eq!(error, "kept staged edits of the missing checkout");
    assert_eq!(fs::read(registration.join("index"))?, index);
    assert_eq!(fs::read_to_string(f.tree.join("tracked"))?, "later edit");
    assert!(f.kept().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_checkout_inside_the_leftover_blocks_the_move() -> Result<()> {
    let pointer = "gitdir: /nonexistent/other\n";
    let files = [("notes", "mine"), ("lib/.git", pointer)];
    let f = Fixture::leftover(&files).await?;
    let error = f.refusal().await;
    assert_eq!(error, format!("{OCCUPIED}it contains another checkout"));
    assert_eq!(fs::read_to_string(f.tree.join("lib/.git"))?, pointer);
    assert_eq!(fs::read_to_string(f.tree.join("notes"))?, "mine");
    assert!(!f.holder().exists());
    Ok(())
}

#[test]
fn low_disk_cleanup_of_a_finished_task_skips_kept_folders() {
    const GIB: u64 = 1 << 30;
    let task = "workspace/tasks/issue";
    let kept = format!("{task}/.left-behind/app-20260304T050607Z");
    let cache = format!("{task}/node_modules");
    let names = ["node_modules/a/index.js", ".venv/pyvenv.cfg", "run.log"];
    let mut files = json!({(format!("{cache}/b/index.js")):"rebuildable"});
    for name in names {
        files[format!("{kept}/{name}")] = json!("kept");
    }
    let reading = json!({
        "total_bytes":100*GIB, "free_bytes":GIB, "now":1_800_000_000_u64,
        "held":[], "assigned":[], "files":files,
        "worktrees":[{"path":"tasks/issue/app","owner":"bot:qa","task_status":"done"}]
    });
    let mut disk = DiskCleanup::new().unwrap();
    let snapshot = Snapshot::from_fixture(&reading).unwrap();
    assert_eq!(disk.check(&snapshot).unwrap(), Some(Sweep::Low));
    assert!(!disk.root().join(cache).exists());
    for name in names {
        let file = disk.root().join(&kept).join(name);
        assert_eq!(fs::read_to_string(file).unwrap(), "kept");
    }
}
