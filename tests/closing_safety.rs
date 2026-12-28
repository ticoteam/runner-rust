//! What closing a task may never delete. Edits "during" a closure are made
//! by the callback that answers whether the task is still closed.
use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

struct Fixture {
    _root: tempfile::TempDir,
    jobs: Jobs,
    state: PathBuf,
    base: PathBuf,
    source: PathBuf,
    /// `tasks/first`, which holds the task's checkout `app` and its scratch.
    folder: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .stdin(Stdio::null())
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "fixture Git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn row() -> Value {
    json!({"repo":"demo/project", "task_id":"first", "link_id":"link",
        "branch":"topic", "path":"tasks/first/app"})
}

fn write(path: PathBuf, body: &str) -> Result<()> {
    fs::create_dir_all(path.parent().expect("fixture folder"))?;
    fs::write(path, body)?;
    Ok(())
}

fn admin(tree: &Path) -> Result<PathBuf> {
    Ok(git(tree, &["rev-parse", "--absolute-git-dir"])?.into())
}

/// Lock a checkout as Git does while writing it, `hours` ago.
fn creation_lock(tree: &Path, reason: &str, hours: u64) -> Result<PathBuf> {
    let lock = admin(tree)?.join("locked");
    fs::write(&lock, reason)?;
    fs::File::options()
        .write(true)
        .open(&lock)?
        .set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))?;
    Ok(lock)
}

#[cfg(unix)]
fn pipe(path: &Path) -> Result<()> {
    let made = Command::new("mkfifo").arg(path).status()?;
    ensure!(made.success(), "fixture pipe failed");
    Ok(())
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let seed = json!({"repo":"demo/project", "files":{
            "tracked":"initial", "node_modules/kept":"tracked", ".gitignore":"private/\nbuild/\n"
        }});
        for op in ["seed", "sync"] {
            jobs.worktree(op, &seed).await?;
        }
        jobs.worktree("add", &row()).await?;
        let state = root.path().canonicalize()?.join("jobs");
        Ok(Self {
            _root: root,
            jobs,
            base: state.join("workspace/repos/demo__project"),
            source: state.join("sources/demo__project"),
            folder: state.join("workspace/tasks/first"),
            state,
        })
    }

    /// An extra clean checkout of the published commit beside the task's.
    fn extra(&self, name: &str) -> Result<PathBuf> {
        let dir = self.folder.join(name);
        let path = dir.to_str().expect("fixture path");
        git(
            &self.base,
            &["worktree", "add", "--detach", path, "origin/main"],
        )?;
        Ok(dir)
    }

    /// Close the task, making `edit` when the callback is asked for the
    /// `at`th time. The fourth question is the first one about scratch.
    async fn close_during(&self, at: usize, edit: impl Fn() -> bool) -> Result<Value> {
        let asked = Cell::new(0);
        let closed = self
            .jobs
            .close_worktree(&row(), || {
                asked.set(asked.get() + 1);
                asked.get() != at || edit()
            })
            .await?;
        assert!(asked.get() >= at, "the edit was never made");
        assert_eq!(closed["state"], "removed");
        Ok(closed)
    }

    async fn close(&self) -> Result<Value> {
        let closed = tokio::time::timeout(
            Duration::from_secs(60),
            self.jobs.close_worktree(&row(), || true),
        )
        .await??;
        assert_eq!(closed["state"], "removed");
        Ok(closed)
    }
}

fn swept(caches: usize, checkouts: usize) -> Value {
    json!({"caches":caches, "checkouts":checkouts})
}

#[tokio::test]
async fn an_edit_made_during_the_sweep_keeps_the_folder_it_is_in() -> Result<()> {
    let f = Fixture::new().await?;
    write(f.folder.join("venv/pyvenv.cfg"), "")?;
    let late = f.folder.join("venv/lib/late");
    let closed = f
        .close_during(4, || write(late.clone(), "late").is_ok())
        .await?;
    assert_eq!(closed["scratch"], swept(0, 0));
    assert_eq!(fs::read_to_string(&late)?, "late");

    // An ignored file and a commit are both invisible to `worktree remove`.
    let f = Fixture::new().await?;
    let suite = f.extra("suite")?;
    let note = suite.join("private/note");
    let closed = f
        .close_during(4, || write(note.clone(), "late").is_ok())
        .await?;
    assert_eq!(closed["scratch"], swept(0, 0));
    assert_eq!(fs::read_to_string(&note)?, "late");

    let f = Fixture::new().await?;
    let suite = f.extra("suite")?;
    let commit = || git(&suite, &["commit", "--allow-empty", "-m", "late"]).is_ok();
    let closed = f.close_during(4, commit).await?;
    assert_eq!(closed["scratch"], swept(0, 0));
    assert_eq!(git(&suite, &["log", "-1", "--format=%s"])?, "late");
    Ok(())
}

#[tokio::test]
async fn a_sweep_stops_for_a_reopened_task_or_a_new_checkout_and_finishes_later() -> Result<()> {
    let f = Fixture::new().await?;
    let suite = f.extra("suite")?;
    write(f.folder.join("venv/pyvenv.cfg"), "")?;
    let reopened = Cell::new(0);
    let closed = f
        .jobs
        .close_worktree(&row(), || {
            reopened.set(reopened.get() + 1);
            reopened.get() < 4
        })
        .await?;
    assert_eq!(closed["scratch"], swept(0, 0));
    assert!(suite.is_dir() && f.folder.join("venv").is_dir());

    // Another repository's link can arrive here while this one is held. Its
    // record is unreadable, so its path is unknown.
    let other = f.state.join("links/other.json");
    let closed = f
        .close_during(3, || fs::write(&other, "unreadable").is_ok())
        .await?;
    assert_eq!(closed["scratch"], swept(0, 0));
    assert!(suite.is_dir() && f.folder.join("venv").is_dir());

    fs::remove_file(other)?;
    assert_eq!(f.close().await?["scratch"], swept(1, 1));
    assert!(!f.folder.exists());
    Ok(())
}

#[tokio::test]
async fn a_checkout_holding_the_only_copy_of_a_commit_stays_until_it_is_published() -> Result<()> {
    let f = Fixture::new().await?;
    // Two equal empty commits made in one second would share their ID.
    let commit = |tree: &Path, name| git(tree, &["commit", "--allow-empty", "-m", name]);

    // Detached work that was left again lives only in this checkout's log.
    let logged = f.extra("logged")?;
    commit(&logged, "logged")?;
    let lost = git(&logged, &["rev-parse", "HEAD"])?;
    git(&logged, &["checkout", "--detach", "origin/main"])?;
    // The remote branch is gone but its fetched copy still names the commit.
    let stale = f.extra("stale")?;
    commit(&stale, "stale")?;
    let head = git(&stale, &["rev-parse", "HEAD"])?;
    git(&f.base, &["update-ref", "refs/remotes/origin/gone", &head])?;
    let own = f.extra("own")?;
    git(&own, &["update-ref", "refs/worktree/saved", "HEAD"])?;
    let hidden = f.extra("hidden")?;
    git(&hidden, &["update-index", "--assume-unchanged", "tracked"])?;
    fs::write(hidden.join("tracked"), "unseen!")?;
    f.extra("published")?;

    assert_eq!(f.close().await?["scratch"], swept(0, 1));
    assert!(!f.folder.join("published").exists());
    assert_eq!(git(&stale, &["rev-parse", "HEAD"])?, head);
    assert_eq!(git(&logged, &["rev-parse", "HEAD@{1}"])?, lost);
    git(&own, &["rev-parse", "--verify", "refs/worktree/saved"])?;
    assert_eq!(fs::read_to_string(hidden.join("tracked"))?, "unseen!");

    let source = f.source.to_str().expect("fixture path");
    git(&stale, &["push", source, "HEAD:refs/heads/gone"])?;
    git(&logged, &["branch", "rescued", &lost])?;
    git(&own, &["update-ref", "-d", "refs/worktree/saved"])?;
    assert_eq!(f.close().await?["scratch"], swept(0, 3));
    assert_eq!(git(&f.base, &["rev-parse", "rescued"])?, lost);
    assert!(hidden.is_dir());
    Ok(())
}

#[tokio::test]
async fn repositories_and_private_files_inside_build_folders_stay() -> Result<()> {
    let f = Fixture::new().await?;
    for (name, kept) in [
        ("cloned", "build/clone/.git/HEAD"),
        ("signed", "build/.env"),
    ] {
        f.extra(name)?;
        write(f.folder.join(name).join(kept), "keep")?;
    }
    f.extra("mirrored")?;
    for bare in ["mirrored/build/mirror", "tmp-pytest/mirror"] {
        write(f.folder.join(bare).join("HEAD"), "keep")?;
        fs::create_dir_all(f.folder.join(bare).join("objects"))?;
        fs::create_dir_all(f.folder.join(bare).join("refs"))?;
    }
    write(f.folder.join("signed-env/pyvenv.cfg"), "")?;
    write(f.folder.join("signed-env/.git-credentials"), "keep")?;
    // An environment made inside a folder of notes.
    write(f.folder.join("research/pyvenv.cfg"), "")?;
    write(f.folder.join("research/notes.md"), "keep")?;
    // Published checkouts, one inside the other, still go.
    f.extra("outer")?;
    f.extra("outer/build/inner")?;
    write(f.folder.join("node_modules/pkg/.env.example"), "")?;

    assert_eq!(f.close().await?["scratch"], swept(1, 2));
    assert!(!f.folder.join("outer").exists());
    assert!(!f.folder.join("node_modules").exists());
    for kept in [
        "cloned/build/clone/.git/HEAD",
        "signed/build/.env",
        "mirrored/build/mirror/HEAD",
        "tmp-pytest/mirror/HEAD",
        "signed-env/.git-credentials",
        "research/notes.md",
    ] {
        assert_eq!(fs::read_to_string(f.folder.join(kept))?, "keep", "{kept}");
    }
    Ok(())
}

#[tokio::test]
async fn closing_refuses_before_saving_when_build_output_hides_private_files() -> Result<()> {
    let f = Fixture::new().await?;
    let tree = f.folder.join("app");
    let private = tree.join("build/.env");
    fs::write(tree.join("tracked"), "unsaved")?;
    write(private.clone(), "keep")?;
    assert!(f.jobs.close_worktree(&row(), || true).await.is_err());
    assert_eq!(fs::read_to_string(&private)?, "keep");
    assert_eq!(fs::read_to_string(tree.join("tracked"))?, "unsaved");
    assert!(git(&f.source, &["rev-parse", "--verify", "wip/link"]).is_err());

    // One that arrives after the copy was made keeps the checkout as well.
    fs::remove_file(&private)?;
    let asked = Cell::new(0);
    let late = || {
        asked.set(asked.get() + 1);
        asked.get() != 2 || write(private.clone(), "late").is_ok()
    };
    assert!(f.jobs.close_worktree(&row(), late).await.is_err());
    assert_eq!(asked.get(), 2);
    assert_eq!(fs::read_to_string(&private)?, "late");

    fs::remove_file(&private)?;
    f.close().await?;
    assert_eq!(git(&f.source, &["show", "wip/link:tracked"])?, "unsaved");
    Ok(())
}

#[tokio::test]
async fn scratch_with_a_stale_creation_lock_goes_only_when_whole_and_old() -> Result<()> {
    let f = Fixture::new().await?;
    let whole = f.extra("whole")?;
    creation_lock(&whole, "initializing", 2)?;
    let recent = f.extra("recent")?;
    let recent_lock = creation_lock(&recent, "initializing", 0)?;
    let person = f.extra("person")?;
    let person_lock = creation_lock(&person, "keep for review", 2)?;
    write(person.join("env/pyvenv.cfg"), "")?;
    // Stopped before the index was written, so nothing there looks tracked.
    let half = f.extra("half")?;
    creation_lock(&half, "initializing", 2)?;
    fs::remove_file(admin(&half)?.join("index"))?;
    fs::write(half.join("tracked"), "init")?;

    assert_eq!(f.close().await?["scratch"], swept(0, 1));
    assert!(!whole.exists());
    assert_eq!(fs::read_to_string(recent_lock)?, "initializing");
    assert_eq!(fs::read_to_string(person_lock)?, "keep for review");
    assert!(person.join("env/pyvenv.cfg").is_file());
    assert_eq!(fs::read_to_string(half.join("tracked"))?, "init");
    assert!(half.join("node_modules/kept").is_file());
    Ok(())
}

#[tokio::test]
async fn a_task_folder_that_is_itself_a_repository_is_not_scratch() -> Result<()> {
    let f = Fixture::new().await?;
    write(f.folder.join(".git/HEAD"), "keep")?;
    write(f.folder.join("node_modules/pkg/file"), "keep")?;
    assert_eq!(f.close().await?["scratch"], swept(0, 0));
    assert!(f.folder.join("node_modules/pkg/file").is_file());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn links_go_with_their_cache_and_nothing_behind_them_does() -> Result<()> {
    use std::os::unix::fs::symlink;
    let f = Fixture::new().await?;
    let outside = f.state.join("outside");
    write(outside.join("env/pyvenv.cfg"), "keep")?;
    write(f.folder.join("venv/pyvenv.cfg"), "")?;
    symlink(&outside, f.folder.join("venv/lib"))?;
    symlink(outside.join("env"), f.folder.join("node_modules"))?;
    assert_eq!(f.close().await?["scratch"], swept(1, 0));
    assert!(!f.folder.join("venv").exists());
    assert!(f.folder.join("node_modules").is_symlink());
    assert_eq!(fs::read_to_string(outside.join("env/pyvenv.cfg"))?, "keep");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn pipes_in_place_of_git_files_never_hold_up_a_closure() -> Result<()> {
    let f = Fixture::new().await?;
    let mut pipes = Vec::new();
    for name in ["index", "locked"] {
        let file = admin(&f.extra(name)?)?.join(name);
        if file.exists() {
            fs::remove_file(&file)?;
        }
        pipes.push(file);
    }
    let rules = f.extra("rules")?.join("sub/.gitignore");
    fs::create_dir(rules.parent().expect("fixture folder"))?;
    pipes.push(rules);
    fs::create_dir(f.folder.join("tagged"))?;
    pipes.push(f.folder.join("tagged/CACHEDIR.TAG"));
    for path in &pipes {
        pipe(path)?;
    }
    assert_eq!(f.close().await?["scratch"], swept(0, 0));
    for path in &pipes {
        assert!(path.symlink_metadata().is_ok(), "{}", path.display());
    }

    // The task's own checkout is refused as quickly.
    let f = Fixture::new().await?;
    let tree = f.folder.join("app");
    let index = admin(&tree)?.join("index");
    fs::remove_file(&index)?;
    pipe(&index)?;
    let error = f.close().await.expect_err("a pipe is not an index");
    assert!(!error.is::<tokio::time::error::Elapsed>());
    assert!(tree.join("tracked").is_file());
    Ok(())
}
