use super::*;
use crate::{
    jobs::{Checkout, Checkouts, Jobs, storage::lock},
    turn::Control,
};
use serde_json::json;
use std::{
    ffi::CString,
    fs::File,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{sync::watch, task::JoinHandle};

/// Git reads `info/attributes` while it writes a checkout. With a pipe there
/// it stops until the test lets it go on.
struct Gate(PathBuf);

impl Gate {
    fn new(base: &Path) -> Result<Self> {
        let info = base.join(".git/info");
        fs::create_dir_all(&info)?;
        let path = info.join("attributes");
        let name = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: the name is a valid C string for the whole call.
        let status = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        ensure!(status == 0, "could not make a pipe");
        Ok(Self(path))
    }

    /// Opens only while Git has the other end open.
    fn reader(&self) -> Option<File> {
        let mut options = fs::OpenOptions::new();
        options.write(true).custom_flags(libc::O_NONBLOCK);
        options.open(&self.0).ok()
    }

    async fn reached(&self) -> Result<File> {
        timeout(Duration::from_secs(15), async {
            loop {
                if let Some(pipe) = self.reader() {
                    return pipe;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("no checkout started")
    }

    /// Git reads the file more than once, so remove it before letting go.
    fn open(self, pipe: File) -> Result<()> {
        fs::remove_file(&self.0)?;
        drop(pipe);
        Ok(())
    }
}

async fn base(jobs: &Jobs, name: &str) -> Result<PathBuf> {
    let row = json!({"repo":name,"files":{"note":"one"}});
    for op in ["seed", "sync"] {
        jobs.worktree(op, &row).await?;
    }
    Ok(Repository::new(&jobs.root, name)?.base)
}

fn task(repo: &str, id: &str, from: &str) -> Value {
    json!({"id":id,"bot":"demo","generation":1,"config":{"repo":repo},
        "task":{"id":id},"lane":format!("task:{id}"),"message":{"from_actor":from}})
}

fn start(
    turns: &Arc<Checkouts>,
    root: &Path,
    row: Value,
    stop: &watch::Sender<Control>,
) -> JoinHandle<Result<Option<Checkout>>> {
    let (turns, root, stop) = (turns.clone(), root.to_owned(), stop.subscribe());
    tokio::spawn(async move { turns.wait(&root, &row, stop).await })
}

#[tokio::test]
async fn new_task_checkouts_are_written_one_at_a_time_across_repositories() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let turns = Arc::new(Checkouts::default());
    let one = Gate::new(&base(&jobs, "acme/one").await?)?;
    let two_base = base(&jobs, "acme/two").await?;
    let two = Gate::new(&two_base)?;
    let local = base(&jobs, "acme/local").await?;
    git(&local, &["update-ref", "-d", "refs/remotes/origin/main"]).await?;
    let (run, stop) = (
        watch::Sender::new(Control::Run),
        watch::Sender::new(Control::Run),
    );

    let first = start(&turns, root, task("acme/one", "first", "bot:peer"), &run);
    let pipe = one.reached().await?;
    assert!(turns.2.try_lock().is_err());
    let second = start(&turns, root, task("acme/two", "second", "bot:peer"), &run);
    sleep(Duration::from_millis(500)).await;
    let stopped = start(
        &turns,
        root,
        task("acme/two", "third", "human:reader"),
        &stop,
    );
    sleep(Duration::from_millis(500)).await;

    // Both are in line and hold nothing that a chat or maintenance needs.
    assert!(!second.is_finished() && !stopped.is_finished());
    assert!(two.reader().is_none());
    drop(lock(&jobs.root, "repository:acme/two")?);
    let mut chat = task("acme/two", "chat", "human:reader");
    chat["task"] = Value::Null;
    chat["lane"] = json!("main");
    let chat = turns.prepare(root, &chat).await?.context("no checkout")?;
    assert_eq!(chat.directory, two_base);
    drop(chat);
    // Nothing is copied without an upstream, so this one does not wait.
    let direct = turns
        .prepare(root, &task("acme/local", "direct", "bot:peer"))
        .await?
        .context("no checkout")?;
    assert_eq!(direct.directory, local);
    stop.send_replace(Control::Stop("paused".into()));
    assert!(stopped.await??.is_none());

    one.open(pipe)?;
    let first = first.await??.context("no checkout")?;
    let pipe = two.reached().await?;
    assert!(turns.2.try_lock().is_err());
    two.open(pipe)?;
    let second = second.await??.context("no checkout")?;
    for (placed, id) in [(&first, "first"), (&second, "second")] {
        assert!(placed.directory.ends_with(id));
        assert_eq!(fs::read_to_string(placed.directory.join("note"))?, "one");
    }
    // The line is checked by path. Both must agree on where a session lives.
    let repo = Repository::new(&jobs.root, "acme/two")?;
    assert!(!needed(&repo, "second").await?);
    assert!(needed(&repo, "third").await?);
    assert!(turns.2.try_lock().is_ok());
    Ok(())
}

#[tokio::test]
async fn an_expired_checkout_is_removed_and_its_turn_never_uses_the_base() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let turns = Checkouts::default();
    let base = base(&jobs, "acme/demo").await?;
    let repo = Repository::new(&jobs.root, "acme/demo")?;
    let neighbor = turns
        .prepare(root, &task("acme/demo", "neighbor", "bot:peer"))
        .await?
        .context("no checkout")?
        .directory;
    fs::write(neighbor.join("draft"), "unsaved")?;
    let cold = neighbor.with_file_name("cold");
    let run = watch::Sender::new(Control::Run);

    for from in ["human:reader", "bot:peer"] {
        let mut row = task("acme/demo", "cold", from);
        row["checkout_timeout_ms"] = json!(2000);
        let gate = Gate::new(&base)?;
        let (answer, pipe) = tokio::join!(turns.wait(root, &row, run.subscribe()), gate.reached());
        let pipe = pipe?;
        let error = answer.err().context("the checkout should expire")?;
        let expired = error.downcast_ref::<TimedOut>().context("other failure")?;
        assert!(expired.left.is_none(), "{expired}");
        assert!(!cold.exists());
        let listed = git(&base, &["worktree", "list", "--porcelain"]).await?;
        assert_eq!(listed.matches("worktree ").count(), 2, "{listed}");
        assert!(
            repo.resolve("refs/heads/tico-session/cold")
                .await?
                .is_none()
        );
        assert!(turns.2.try_lock().is_ok());
        drop(lock(&jobs.root, "repository:acme/demo")?);
        gate.open(pipe)?;
        assert_eq!(git(&base, &["status", "--porcelain"]).await?, "");
    }

    assert_eq!(fs::read_to_string(neighbor.join("draft"))?, "unsaved");
    let retried = turns
        .prepare(root, &task("acme/demo", "cold", "bot:peer"))
        .await?
        .context("no checkout")?;
    assert_eq!(retried.directory, cold);
    assert_eq!(fs::read_to_string(cold.join("note"))?, "one");
    Ok(())
}

/// Hold the checkout phase of a real worktree add until the session timer
/// expires. In particular, failure before Git registers the tree cannot pass.
#[tokio::test]
async fn timeout_after_git_registration_preserves_a_preexisting_private_branch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let name = "fixture/timeout";
    let base = base(&jobs, name).await?;
    let repo = Repository::new(&jobs.root, name)?;
    let turns = Checkouts::default();
    let other = turns
        .prepare(root, &task(name, "neighbor", "bot:peer"))
        .await?
        .context("no neighbor")?
        .directory;
    fs::write(other.join("draft"), b"neighbor\0draft")?;
    let mut row = task(name, "resume", "human:reader");
    let path = other.with_file_name("resume");
    let branch = "refs/heads/tico-session/resume";
    let admin = base.join(".git/worktrees/resume");
    let control = watch::Sender::new(Control::Run);

    for private in [false, true] {
        let before = repo.resolve(branch).await?;
        assert_eq!(before.is_some(), private);
        row["checkout_timeout_ms"] = json!(2000);
        let gate = Gate::new(&base)?;
        let observe = async {
            let pipe = gate.reached().await?;
            ensure!(path.join(".git").is_file(), "no linked checkout");
            ensure!(
                fs::read_to_string(admin.join("gitdir"))?.trim_end() == text(&path.join(".git"))?,
                "incorrect Git reverse link"
            );
            ensure!(
                admin.join("locked").is_file(),
                "Git already released its lock"
            );
            ensure!(
                fs::read_to_string(admin.join("HEAD"))?.trim_end() == format!("ref: {branch}"),
                "unexpected registered branch"
            );
            Ok::<_, anyhow::Error>(pipe)
        };
        let (result, observed) = tokio::join!(turns.wait(root, &row, control.subscribe()), observe);
        gate.open(observed?)?;
        let error = result.err().context("expected timeout")?;
        let timeout = error.downcast_ref::<TimedOut>().context("not a timeout")?;
        assert!(timeout.left.is_none(), "{timeout}");
        assert!(!path.try_exists()? && !admin.try_exists()?);
        assert_eq!(
            git(&base, &["worktree", "list", "--porcelain"])
                .await?
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            2
        );
        assert_eq!(repo.resolve(branch).await?, before);
        assert_eq!(fs::read(other.join("draft"))?, b"neighbor\0draft");
        drop(lock(&jobs.root, "repository:fixture/timeout")?);
        row.as_object_mut().unwrap().remove("checkout_timeout_ms");
        let retry = turns
            .wait(root, &row, control.subscribe())
            .await?
            .context("no retry checkout")?;
        assert_eq!(retry.directory, path);
        assert!(!admin.join("locked").try_exists()?);
        if let Some(expected) = before {
            assert_eq!(git(&path, &["rev-parse", "HEAD"]).await?, expected);
            assert_eq!(fs::read(path.join("note"))?, b"local only");
        } else {
            fs::write(path.join("note"), "local only")?;
            git(&path, &["commit", "-am", "private tip"]).await?;
            assert_eq!(
                git(&path, &["rev-list", "--count", "origin/main..HEAD"]).await?,
                "1"
            );
            drop(retry);
            git(&base, &["worktree", "remove", text(&path)?]).await?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Interference {
    Draft,
    Tracked,
    Move,
    Lock,
}

async fn preserve_partial(change: Interference) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let jobs = Jobs::new(root)?;
    let name = "fixture/partial";
    let base = base(&jobs, name).await?;
    let repo = Repository::new(&jobs.root, name)?;
    let turns = Checkouts::default();
    let neighbor = turns
        .prepare(root, &task(name, "neighbor", "bot:peer"))
        .await?
        .context("no neighbor")?
        .directory;
    let path = neighbor.with_file_name("partial");
    let branch = "refs/heads/tico-session/partial";
    let admin = base.join(".git/worktrees/partial");
    assert!(repo.resolve(branch).await?.is_none());
    let moved = git(
        &base,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-m",
            "independent tip",
        ],
    )
    .await?;
    let gate = Gate::new(&base)?;
    let mut row = task(name, "partial", "human:reader");
    row["checkout_timeout_ms"] = json!(2000);
    let control = watch::Sender::new(Control::Run);
    let intervene = async {
        let pipe = gate.reached().await?;
        ensure!(path.join(".git").is_file(), "not registered");
        let lock = fs::read(admin.join("locked"))?;
        let mut tip = repo.resolve(branch).await?.context("missing branch")?;
        match change {
            Interference::Draft => fs::write(path.join("draft"), b"new\0draft")?,
            Interference::Tracked => fs::write(path.join("note"), b"two")?,
            Interference::Move => {
                git(&base, &["update-ref", branch, &moved, &tip]).await?;
                tip = moved;
            }
            Interference::Lock => fs::write(admin.join("HEAD.lock"), b"other owner")?,
        }
        Ok::<_, anyhow::Error>((pipe, lock, tip))
    };
    let (result, evidence) = tokio::join!(turns.wait(root, &row, control.subscribe()), intervene);
    let (pipe, lock, tip) = evidence?;
    gate.open(pipe)?;
    let error = result.err().context("expected timeout")?;
    let timed = error.downcast_ref::<TimedOut>().context("not a timeout")?;
    assert!(timed.left.is_some());
    row.as_object_mut().unwrap().remove("checkout_timeout_ms");
    for retry in [false, true] {
        if retry {
            assert!(turns.wait(root, &row, control.subscribe()).await.is_err());
        }
        assert_eq!(repo.resolve(branch).await?.as_deref(), Some(tip.as_str()));
        assert_eq!(fs::read(admin.join("locked"))?, lock);
        assert_eq!(
            fs::read_to_string(admin.join("gitdir"))?.trim_end(),
            text(&path.join(".git"))?
        );
        assert!(path.join(".git").is_file());
        match change {
            Interference::Draft => assert_eq!(fs::read(path.join("draft"))?, b"new\0draft"),
            Interference::Tracked => assert_eq!(fs::read(path.join("note"))?, b"two"),
            Interference::Lock => assert_eq!(fs::read(admin.join("HEAD.lock"))?, b"other owner"),
            Interference::Move => (),
        }
    }
    Ok(())
}

#[tokio::test]
async fn timeout_keeps_an_unexpected_file_and_registration() -> Result<()> {
    preserve_partial(Interference::Draft).await
}

#[tokio::test]
async fn timeout_keeps_a_tracked_name_written_after_registration() -> Result<()> {
    preserve_partial(Interference::Tracked).await
}

#[tokio::test]
async fn timeout_keeps_a_branch_moved_while_git_was_stalled() -> Result<()> {
    preserve_partial(Interference::Move).await
}

#[tokio::test]
async fn timeout_keeps_another_writers_git_lock() -> Result<()> {
    preserve_partial(Interference::Lock).await
}
