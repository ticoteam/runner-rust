//! All child programs are selected here. No command string is evaluated by a shell.
use super::storage::inside;
use anyhow::{Result, bail, ensure};
use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time::timeout,
};

/// Owns a child and its private process group. Dropping it, also on
/// cancellation, stops every member while the leader is still unreaped.
pub(crate) struct Group {
    pub child: Child,
}

impl Group {
    pub fn spawn(mut command: Command) -> Result<Self> {
        command.kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        Ok(Self {
            child: command.spawn()?,
        })
    }

    #[cfg(unix)]
    fn signal(&self, signal: i32) {
        // A successful wait releases the leader's numeric identity. Tokio
        // clears id() at that boundary. Never retain the number for Drop.
        if let Some(pid) = self.child.id().and_then(|id| i32::try_from(id).ok())
            && pid > 1
        {
            // SAFETY: this is the unreaped child group established at spawn.
            unsafe { libc::kill(-pid, signal) };
        }
    }

    pub async fn halt(&mut self, grace: Duration) {
        #[cfg(unix)]
        self.signal(libc::SIGTERM);
        #[cfg(not(unix))]
        let _ = self.child.start_kill();
        if timeout(grace, self.child.wait()).await.is_err() {
            let _ = self.kill().await;
        }
    }

    /// A watcher must not leave a writer behind once it returns. On Linux
    /// observe the leader's exit while its process group is still reserved.
    pub(crate) async fn wait_and_stop_descendants(
        &mut self,
    ) -> std::io::Result<std::process::ExitStatus> {
        #[cfg(target_os = "linux")]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut changes = signal(SignalKind::child())?;
            while !self.leader_exited()? {
                if changes.recv().await.is_none() {
                    return Err(std::io::Error::other("watcher exit watcher closed"));
                }
            }
            // Terminate any lingering descendants in this private group before
            // reaping the leader and releasing its pgid.
            self.signal(libc::SIGKILL);
        }
        self.child.wait().await
    }

    #[cfg(target_os = "linux")]
    fn leader_exited(&self) -> std::io::Result<bool> {
        let Some(pid) = self.child.id() else {
            return Ok(true);
        };
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        loop {
            // SAFETY: writable siginfo_t and our unreaped child pid. WNOWAIT
            // keeps the leader reserved until we have signalled the group.
            let res = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if res == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
        // SAFETY: waitid succeeded; si_pid() == 0 means the leader is still running.
        Ok(unsafe { info.assume_init().si_pid() } != 0)
    }

    /// Stop the whole group at once and reap its leader.
    pub async fn kill(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        self.signal(libc::SIGKILL);
        self.child.kill().await
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // Cancellation while reading may leave the child holding the pipes.
        #[cfg(unix)]
        self.signal(libc::SIGKILL);
    }
}

fn bare(program: &str, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

pub(super) fn fake(work: &Path, description: &str, id: &str, docker: bool) -> Result<Command> {
    let (name, args) = description.split_once(' ').unwrap_or((description, ""));
    ensure!(
        args.len() <= 96_000 && !args.contains('\0'),
        "invalid arguments"
    );
    let mut cmd = match name {
        "true" | "false" if args.is_empty() => bare(name, work),
        "echo" => {
            let mut c = bare("printf", work);
            c.args(["%s\n", args]);
            c
        }
        "sleep" => {
            let seconds = args.parse::<u32>()?;
            ensure!(seconds <= 86_400, "sleep too long");
            let mut c = bare("sleep", work);
            c.arg(seconds.to_string());
            c
        }
        "env" if args.is_empty() => {
            let mut c = bare("printenv", work);
            c.arg("TICO_JOB_ID");
            if docker {
                c.arg("COMPOSE_PROJECT_NAME");
            }
            c
        }
        "cat" => {
            let file = inside(work, args)?;
            ensure!(file.is_file(), "expected a regular input file");
            let mut c = bare("cat", work);
            c.arg(file);
            c
        }
        "exit" => match args.parse::<u8>()? {
            0 => bare("true", work),
            1 => bare("false", work),
            _ => bail!("synthetic exit must be 0 or 1"),
        },
        _ => bail!("unknown synthetic command"),
    };
    let folder = work.parent().expect("work directory under job folder");
    cmd.env("TICO_JOB_ID", id)
        .env("TMPDIR", folder.join("tmp"))
        .env("HOME", work)
        .env("OUT", folder.join("out"));
    if docker {
        cmd.env("COMPOSE_PROJECT_NAME", format!("tico-{id}"));
    }
    // A hard exit skips Group::drop. All fixture commands are direct children
    // with no descendants, so Linux can end them even if the worker is killed.
    #[cfg(target_os = "linux")]
    {
        let parent = std::process::id();
        // SAFETY: only async-signal-safe operations in the forked child.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Cover a parent death between fork and installing the signal.
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
    Ok(cmd)
}

pub(super) fn side_child() -> Result<Group> {
    let mut cmd = bare("sleep", &std::env::temp_dir());
    cmd.arg("86400").stdout(Stdio::null()).stderr(Stdio::null());
    Group::spawn(cmd)
}

pub(super) type Tail = Arc<Mutex<Vec<u8>>>;

pub(super) async fn drain(mut pipe: impl AsyncRead + Unpin, tail: Tail) -> Result<()> {
    let mut buf = [0; 8192];
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        let mut log = tail.lock().unwrap();
        log.extend_from_slice(&buf[..n]);
        let excess = log.len().saturating_sub(16_000);
        log.drain(..excess);
    }
}

pub(super) fn log(tail: &Tail) -> String {
    String::from_utf8_lossy(&tail.lock().unwrap()).replace('\0', "")
}

pub(super) async fn setup(work: &Path, description: &str) -> Result<()> {
    if description.is_empty() {
        return Ok(());
    }
    let mut cmd = fake(work, description, "setup", false)?;
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let mut process = Group::spawn(cmd)?;
    let status = timeout(Duration::from_secs(600), process.child.wait()).await??;
    ensure!(status.success(), "setup failed");
    Ok(())
}

pub(super) async fn git_status(work: &Path, args: &[&str]) -> Result<(ExitStatus, String)> {
    tracked_git(work, args, None).await
}

async fn tracked_git(
    work: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<(ExitStatus, String)> {
    let began = std::time::Instant::now();
    let result = git_output(work, args, index).await;
    let (code, fault) = match &result {
        Ok((status, _)) => (status.code(), None),
        Err(err) if err.is::<tokio::time::error::Elapsed>() => (None, Some("timeout")),
        Err(_) => (None, Some("io")),
    };
    crate::state::flight::git(work, args, began.elapsed().as_millis() as u64, code, fault);
    result
}

/// A scratch index for preparing a tree without changing the checkout's index.
pub(super) struct ScratchIndex(tempfile::TempDir);

impl ScratchIndex {
    pub fn new(parent: &Path) -> Result<Self> {
        Ok(Self(tempfile::tempdir_in(parent)?))
    }

    pub async fn git(&self, work: &Path, args: &[&str]) -> Result<String> {
        let index = inside(self.0.path(), "index")?;
        let (status, text) = git_output(work, args, Some(&index)).await?;
        ensure!(status.success(), "Git scratch index operation failed");
        Ok(text)
    }
}

async fn git_output(
    work: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<(ExitStatus, String)> {
    let mut cmd = bare("git", work);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    cmd.env("HOME", work)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", work.parent().unwrap_or(work))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_AUTHOR_NAME", "Runner Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Runner Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "gc.auto=0",
            "-c",
            "submodule.recurse=false",
        ])
        .args(args)
        .stderr(Stdio::null());
    let mut process = Group::spawn(cmd)?;
    let mut pipe = process.child.stdout.take().unwrap().take(2_000_001);
    let mut bytes = Vec::new();
    let finished = timeout(Duration::from_secs(300), async {
        pipe.read_to_end(&mut bytes).await?;
        ensure!(bytes.len() < 2_000_001, "Git output exceeds limit");
        Ok::<_, anyhow::Error>(process.child.wait().await?)
    })
    .await;
    let status = match finished {
        Ok(result) => result?,
        Err(elapsed) => {
            process.halt(Duration::from_secs(2)).await;
            return Err(anyhow::Error::from(elapsed).context("Git operation timed out"));
        }
    };
    let text = String::from_utf8(bytes)?;
    Ok((status, text.trim_end_matches('\n').to_owned()))
}

pub(super) async fn git(work: &Path, args: &[&str]) -> Result<String> {
    git_with_index(work, args, None).await
}

pub(super) async fn git_with_index(
    work: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<String> {
    let (status, text) = tracked_git(work, args, index).await?;
    ensure!(status.success(), "Git {} failed", args[0]);
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stopping_or_dropping_a_group_ends_its_descendants() -> Result<()> {
        for dropped in [true, false] {
            let mut cmd = bare("sh", &std::env::temp_dir());
            cmd.args(["-c", "sleep 60 & echo ready; wait"]);
            let mut group = Group::spawn(cmd)?;
            let mut pipe = group.child.stdout.take().unwrap();
            let mut ready = [0; 6];
            pipe.read_exact(&mut ready).await?;
            if dropped {
                drop(group);
            } else {
                group.kill().await?;
            }
            // Every member inherited the pipe, so its end proves they are gone.
            let mut rest = Vec::new();
            timeout(Duration::from_secs(10), pipe.read_to_end(&mut rest)).await??;
            assert!(rest.is_empty());
        }
        Ok(())
    }
}
