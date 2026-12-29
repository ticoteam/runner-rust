//! Outside changes during the source query of a mirror rebuild, and base
//! clones that fail. Every repository is synthetic and in one private root.
#![cfg(unix)]
use anyhow::{Context, Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::time::sleep;

const LIMIT: Duration = Duration::from_secs(20);

fn git_from(path: &Path, args: &[&str], input: Stdio) -> Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .stdin(input)
        .output()?;
    ensure!(output.status.success(), "fixture Git operation failed");
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn git(path: &Path, args: &[&str]) -> Result<String> {
    git_from(path, args, Stdio::null())
}

/// Holds the source query open. Git reads HEAD before it lists any refs, so a
/// FIFO there stops the source side until the fixture answers. The damaged
/// mirror's own fetch fails earlier and never opens the source.
struct Pause {
    head: PathBuf,
    saved: PathBuf,
}

impl Pause {
    fn new(source: &Path) -> Result<Self> {
        let head = source.join(".git/HEAD");
        let saved = source.join(".git/HEAD.saved");
        fs::rename(&head, &saved)?;
        let name = CString::new(head.as_os_str().as_bytes())?;
        // SAFETY: the NUL-terminated name is alive for the call.
        let status = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        ensure!(status == 0, std::io::Error::last_os_error());
        Ok(Self { head, saved })
    }

    /// Opening the write side succeeds only once Git has the read side.
    async fn reached(&self) -> Result<File> {
        let began = Instant::now();
        loop {
            match OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&self.head)
            {
                Ok(file) => return Ok(file),
                Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {}
                Err(error) => return Err(error.into()),
            }
            ensure!(began.elapsed() < LIMIT, "the source was never queried");
            sleep(Duration::from_millis(5)).await;
        }
    }

    /// Restore the real file first, so only the waiting read uses the FIFO.
    fn answer(&self, mut waiting: File) -> Result<()> {
        let head = fs::read(&self.saved)?;
        fs::rename(&self.saved, &self.head)?;
        waiting.write_all(&head)?;
        Ok(())
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    jobs: Jobs,
    state: PathBuf,
    source: PathBuf,
    mirror: PathBuf,
    base: PathBuf,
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
            base: state.join("workspace/repos/acme__web"),
            state,
            temp,
        };
        let row = json!({"repo":"acme/web","files":{"note":"first"}});
        f.jobs.worktree("seed", &row).await?;
        f.jobs.refresh_mirror("acme/web").await?;
        Ok(f)
    }

    async fn sync(&self) -> Result<Value> {
        let row = json!({"repo":"acme/web"});
        self.jobs.worktree("sync", &row).await
    }

    fn damage(&self) -> Result<()> {
        git(&self.mirror, &["pack-refs", "--all"])?;
        self.lose_refs()
    }

    fn lose_refs(&self) -> Result<()> {
        Ok(fs::remove_dir_all(self.mirror.join("refs"))?)
    }

    /// An outside repair makes the mirror readable again.
    fn restore_refs(&self) -> Result<()> {
        Ok(fs::create_dir_all(self.mirror.join("refs/heads"))?)
    }

    fn add_worktree(&self) -> Result<PathBuf> {
        let task = self.temp.path().join("task");
        let path = task.to_str().context("fixture path")?;
        git(&self.mirror, &["worktree", "add", "--detach", path])?;
        fs::write(task.join("draft"), "unpublished")?;
        Ok(task)
    }

    fn count(path: &Path) -> Result<usize> {
        Ok(fs::read_dir(path.parent().context("fixture parent")?)?.count())
    }

    /// Refresh a damaged mirror and act while the source query is waiting.
    async fn during_query<T>(
        &self,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<(Result<Value>, T)> {
        self.damage()?;
        let pause = Pause::new(&self.source)?;
        let (result, acted) = tokio::join!(self.jobs.refresh_mirror("acme/web"), async {
            let waiting = pause.reached().await?;
            let acted = action();
            // Let Git finish even if the fixture's own step failed.
            pause.answer(waiting)?;
            acted
        });
        Ok((result, acted?))
    }

    /// The same, for a change that must leave the mirror where it is.
    async fn refused<T>(&self, reason: &str, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let config = fs::read(self.mirror.join("config"))?;
        let (result, acted) = self.during_query(action).await?;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("needs attention"), "{error}");
        assert!(error.contains(reason), "{error}");
        assert_eq!(fs::read(self.mirror.join("config"))?, config);
        // Neither a broken copy nor an unfinished clone is left beside it.
        assert_eq!(Self::count(&self.mirror)?, 1);
        Ok(acted)
    }
}

#[tokio::test]
async fn a_quiet_source_query_still_allows_the_rebuild() -> Result<()> {
    let f = Fixture::new().await?;
    let (result, ()) = f.during_query(|| Ok(())).await?;
    let result = result?;
    assert_eq!(result["refreshed"], true);
    let kept = result["preserved_mirror"].as_str().context("kept copy")?;
    assert!(kept.starts_with("acme__web.broken-"));
    assert_eq!(Fixture::count(&f.mirror)?, 2);
    Ok(())
}

#[tokio::test]
async fn relocation_refuses_a_worktree_added_during_the_source_query() -> Result<()> {
    let f = Fixture::new().await?;
    let task = f
        .refused("may still be in use", || {
            f.restore_refs()?;
            f.add_worktree()
        })
        .await?;
    assert_eq!(
        git(&task, &["rev-parse", "HEAD"])?,
        git(&f.source, &["rev-parse", "HEAD"])?
    );
    assert_eq!(fs::read_to_string(task.join("draft"))?, "unpublished");
    Ok(())
}

#[tokio::test]
async fn relocation_refuses_a_late_worktree_even_if_the_mirror_is_damaged_again() -> Result<()> {
    let f = Fixture::new().await?;
    let task = f
        .refused("registered worktrees", || {
            f.restore_refs()?;
            let task = f.add_worktree()?;
            f.lose_refs()?;
            Ok(task)
        })
        .await?;
    assert_eq!(fs::read_to_string(task.join("draft"))?, "unpublished");
    // The worktree works again once a person restores the ref directory.
    f.restore_refs()?;
    git(&task, &["status", "--porcelain"])?;
    Ok(())
}

#[tokio::test]
async fn relocation_refuses_an_object_user_added_during_the_source_query() -> Result<()> {
    let f = Fixture::new().await?;
    let user = f.state.join("workspace/repos/dependent");
    let paths = [f.mirror.to_str().unwrap(), user.to_str().unwrap()];
    f.refused("uses this mirror's objects", || {
        f.restore_refs()?;
        git(&f.state, &["clone", "--shared", paths[0], paths[1]])?;
        f.lose_refs()
    })
    .await?;
    assert_eq!(fs::read_to_string(user.join("note"))?, "first");
    git(&user, &["cat-file", "-e", "HEAD:note"])?;
    Ok(())
}

#[tokio::test]
async fn relocation_refuses_refs_and_locks_changed_during_the_source_query() -> Result<()> {
    let f = Fixture::new().await?;
    let packed = f.mirror.join("packed-refs");
    let tip = git(&f.mirror, &["rev-parse", "refs/heads/main"])?;
    f.refused("changed during inspection", || {
        let mut file = OpenOptions::new().append(true).open(&packed)?;
        writeln!(file, "{tip} refs/heads/zz-late")?;
        Ok(())
    })
    .await?;
    assert!(fs::read_to_string(&packed)?.contains("refs/heads/zz-late"));

    let f = Fixture::new().await?;
    let lock = f.mirror.join("packed-refs.lock");
    f.refused("retry when Git has finished", || {
        fs::write(&lock, "new owner")?;
        Ok(())
    })
    .await?;
    assert_eq!(fs::read_to_string(lock)?, "new owner");
    Ok(())
}

#[tokio::test]
async fn a_readable_mirror_that_cannot_be_cloned_stays_and_leaves_no_half_clone() -> Result<()> {
    let f = Fixture::new().await?;
    // Unpack the mirror, then lose one file's contents. Its refs and commit
    // stay readable, so a refresh without new commits does not notice.
    let packs = f.temp.path().join("packs");
    fs::rename(f.mirror.join("objects/pack"), &packs)?;
    fs::create_dir(f.mirror.join("objects/pack"))?;
    for entry in fs::read_dir(&packs)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "pack") {
            let input = File::open(path)?.into();
            git_from(&f.mirror, &["unpack-objects", "-q"], input)?;
        }
    }
    let blob = git(&f.mirror, &["rev-parse", "refs/heads/main:note"])?;
    let folder = f.mirror.join("objects").join(&blob[..2]);
    let object = folder.join(&blob[2..]);
    let away = f.temp.path().join("blob");
    fs::rename(&object, &away)?;

    let error = f.sync().await.unwrap_err().to_string();
    assert!(error.contains("needs attention"), "{error}");
    assert!(error.contains("could not be cloned"), "{error}");
    assert!(error.contains("fsck --full"), "{error}");
    assert!(!f.base.exists());
    assert_eq!(Fixture::count(&f.base)?, 0);
    assert_eq!(Fixture::count(&f.mirror)?, 1);

    // The failed attempt does not block the next one after a manual repair.
    fs::rename(away, object)?;
    let ready = f.sync().await?;
    assert_eq!(ready["state"], "ready");
    assert!(ready["preserved_mirror"].is_null());
    assert_eq!(fs::read_to_string(f.base.join("note"))?, "first");
    Ok(())
}

#[tokio::test]
async fn a_base_clone_that_cannot_be_sealed_is_withdrawn_and_can_be_retried() -> Result<()> {
    let f = Fixture::new().await?;
    // A directory in place of the record makes the atomic save fail.
    let seal = f.state.join("metadata/acme__web/base");
    fs::create_dir(&seal)?;
    assert!(f.sync().await.is_err());
    assert!(!f.base.exists());
    assert_eq!(Fixture::count(&f.base)?, 0);
    let retained = seal
        .parent()
        .unwrap()
        .read_dir()?
        .collect::<std::io::Result<Vec<_>>>()?;
    let copy = retained
        .iter()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("unsealed-"))
        .expect("unsealed clone retained");
    assert_eq!(fs::read_to_string(copy.path().join("note"))?, "first");
    fs::remove_dir(&seal)?;
    assert_eq!(f.sync().await?["state"], "ready");
    assert!(seal.is_file());
    Ok(())
}

#[tokio::test]
async fn an_unmanaged_folder_at_the_base_path_is_left_as_it_is() -> Result<()> {
    let f = Fixture::new().await?;
    fs::create_dir_all(&f.base)?;
    fs::write(f.base.join("draft"), "someone else")?;
    assert!(f.sync().await.is_err());
    assert_eq!(fs::read_to_string(f.base.join("draft"))?, "someone else");
    assert_eq!(Fixture::count(&f.base)?, 1);
    fs::remove_dir_all(&f.base)?;
    assert_eq!(f.sync().await?["state"], "ready");
    Ok(())
}
