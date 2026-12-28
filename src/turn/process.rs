//! Pipe ownership stays with the Worker, including while it is parked.
use super::{Effect, Store, Worker};
use crate::lifecycle::SessionOutput;
use crate::providers::ClaudeStderr;
use anyhow::{Context, Result};
use serde_json::json;
use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    process::ExitStatus,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, BufReader, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};

const FRAME: usize = 64 * 1024 * 1024;
const DRAIN: Duration = Duration::from_millis(100);
const SAMPLE: Duration = Duration::from_secs(1);

// Only Worker::launch constructs commands. Keep the raw handle private so even
// the keeper's synchronous liveness checks cannot reap ahead of group cleanup.
pub(super) struct Fixture(Child);

impl Fixture {
    pub(super) fn spawn(cmd: &mut Command) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        // SAFETY: setsid is async-signal-safe. The error path only reads errno.
        // Spawn fails if we cannot isolate the child from the caller's session.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.spawn().map(Self)
    }

    // Stop only our private group, either on request or once the leader exits.
    // A true result allows the caller to reap. Never store the numeric id.
    #[cfg(target_os = "linux")]
    fn stop_group(&self, force: bool) -> io::Result<bool> {
        let Some(pid) = self.0.id() else {
            return Ok(true);
        };
        if pid <= 1 || pid > i32::MAX as u32 {
            return Err(io::Error::other("invalid fixture leader"));
        }
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        loop {
            // SAFETY: the buffer is writable and the exact positive child id
            // comes from our handle. WNOWAIT leaves its identity reserved.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result == 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        // SAFETY: successful waitid initialized the status, with pid zero
        // when no exit is pending. No other code owns or waits on this child.
        if !force && unsafe { info.assume_init().si_pid() } == 0 {
            return Ok(false);
        }
        // SAFETY: setsid made this unreaped leader the group owner. No process
        // from an unrelated session can join it. Never signal after wait.
        if unsafe { libc::kill(-(pid as i32), libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(true)
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        #[cfg(target_os = "linux")]
        if !self.stop_group(false)? {
            return Ok(None);
        }
        self.0.try_wait()
    }

    pub(super) async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(target_os = "linux")]
        {
            use tokio::signal::unix::{SignalKind, signal};
            // Subscribe before probing, including when the child has already
            // exited. A notification can also be for some other worker.
            let mut changes = signal(SignalKind::child())?;
            while !self.stop_group(false)? {
                if changes.recv().await.is_none() {
                    return Err(io::Error::other("fixture exit watcher closed"));
                }
            }
        }
        self.0.wait().await
    }

    fn start_kill(&mut self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            self.stop_group(true).map(|_| ())
        }
        #[cfg(not(target_os = "linux"))]
        self.0.start_kill()
    }

    pub(super) async fn kill(&mut self) -> io::Result<()> {
        self.start_kill()?;
        self.0.wait().await.map(|_| ())
    }
}

#[cfg(target_os = "linux")]
impl Drop for Fixture {
    fn drop(&mut self) {
        // Cancellation cannot await cleanup. Stop the group before Tokio
        // takes over direct-child termination and reaping on handle drop.
        let _ = self.start_kill();
    }
}

// Interpose below Lines so its cancel-safe partial record and the idle
// reader share the same budget. Count bytes before LF, including any CR.
pub(super) struct Bounded<R> {
    source: R,
    limit: usize,
    used: usize,
    failed: bool,
}

impl<R> Bounded<R> {
    fn new(source: R, limit: usize) -> Self {
        Self {
            source,
            limit,
            used: 0,
            failed: false,
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for Bounded<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "provider frame too large");
        if this.failed {
            return Poll::Ready(Err(invalid()));
        }
        let start = buf.filled().len();
        ready!(Pin::new(&mut this.source).poll_read(cx, buf))?;
        let mut valid = start;
        for part in buf.filled()[start..].split_inclusive(|b| *b == b'\n') {
            let terminated = part.ends_with(b"\n");
            let size = part.len() - usize::from(terminated);
            if size > this.limit - this.used {
                this.failed = true;
                // Deliver any earlier complete records in this same read.
                buf.set_filled(valid);
                if valid == start {
                    return Poll::Ready(Err(invalid()));
                }
                break;
            }
            this.used = if terminated { 0 } else { this.used + size };
            valid += part.len();
        }
        Poll::Ready(Ok(()))
    }
}

pub(super) type Output = SessionOutput<BufReader<Bounded<ChildStdout>>, ChildStdin>;

// The synthetic children have a closed vocabulary. Match whole lines
// without retaining raw stderr, even temporarily between read calls.
const FAULT: &str = "Synthetic provider fault";
const OVERSIZED: &str = "[oversized stderr line omitted]";
const REDACTED: &str = "[redacted]";
const HISTORY: usize = 200;
const LINE: usize = 8192;

#[derive(Default)]
struct Tail {
    claude: ClaudeStderr,
    lines: VecDeque<&'static str>,
    bytes: usize,
    unknown: bool,
    dirty: bool,
}

impl Tail {
    fn push(&mut self, data: &[u8]) {
        for b in data {
            if *b == b'\n' {
                self.finish_line();
            } else if self.bytes <= LINE {
                self.unknown |= FAULT.as_bytes().get(self.bytes) != Some(b);
                self.bytes += 1;
            }
        }
    }

    fn finish_line(&mut self) {
        let label = if self.bytes > LINE {
            OVERSIZED
        } else if self.unknown || self.bytes != FAULT.len() {
            REDACTED
        } else {
            FAULT
        };
        // Even 200 copies of the longest label fit well under 64 KiB.
        if self.lines.len() == HISTORY {
            self.lines.pop_front();
        }
        self.lines.push_back(label);
        self.dirty = true;
        self.bytes = 0;
        self.unknown = false;
    }

    fn snapshot(&mut self) -> Option<Effect> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let tail = self.lines.make_contiguous().join("\n");
        Some(Effect::Event(
            json!({"kind":"diagnostic","stderr_tail":tail}),
        ))
    }
}

pub(super) struct Stderr {
    tail: Arc<Mutex<Tail>>,
    task: JoinHandle<()>,
    next_sample: Instant,
    reaped: bool,
}

impl Stderr {
    fn drain(mut reader: impl AsyncRead + Unpin + Send + 'static, claude: bool) -> Self {
        let tail = Arc::new(Mutex::new(Tail::default()));
        let sink = tail.clone();
        let task = tokio::spawn(async move {
            let mut buf = [0; 4096];
            while let Ok(n) = reader.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut tail = sink.lock().unwrap();
                if claude {
                    tail.claude.push(&buf[..n]);
                }
                tail.push(&buf[..n]);
            }
            let mut tail = sink.lock().unwrap();
            if tail.bytes > 0 {
                tail.finish_line();
            }
        });
        Self {
            tail,
            task,
            next_sample: Instant::now() + SAMPLE,
            reaped: false,
        }
    }

    pub(super) fn new_turn(&mut self) {
        *self.tail.lock().unwrap() = Tail::default();
        self.next_sample = Instant::now() + SAMPLE;
    }

    async fn finish(&mut self) -> Option<Effect> {
        if timeout(DRAIN, &mut self.task).await.is_err() {
            self.task.abort();
        }
        self.tail.lock().unwrap().snapshot()
    }
}

impl Drop for Stderr {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn pipes(fixture: &mut Fixture, runtime: &str) -> Result<(Output, Stderr)> {
    let child = &mut fixture.0;
    let stdin = child.stdin.take().context("missing provider stdin")?;
    let stdout = child.stdout.take().context("missing provider stdout")?;
    let stderr = child.stderr.take().context("missing provider stderr")?;
    let reader = BufReader::new(Bounded::new(stdout, FRAME));
    let output = SessionOutput::with_input(reader, runtime, stdin);
    let claude = matches!(runtime, "claude" | "claude-code");
    Ok((output, Stderr::drain(stderr, claude)))
}

/// Filter fixture relay keys before recording or parsing provider output.
pub(super) fn without_relay_keys<'a>(line: &'a str, keys: &[String]) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let mut clean = Cow::Borrowed(line);
    if !keys.is_empty()
        && line.contains("\\u")
        && let Ok(frame) = serde_json::from_str::<serde_json::Value>(line)
    {
        clean = Cow::Owned(frame.to_string());
    }
    for key in keys {
        if !key.is_empty() && clean.contains(key) {
            clean = Cow::Owned(clean.replace(key, REDACTED));
        }
    }
    clean
}

impl Worker {
    pub(super) async fn receive(&mut self, store: &Store, id: &str) -> Result<Option<Vec<Effect>>> {
        let record = tokio::select! {
            biased;
            _ = sleep_until(self.stderr.next_sample) => {
                // Drain final records for a bounded interval if another
                // writer retains stdout. Preserve that deadline across polls.
                if self.stderr.reaped {
                    return Ok(None);
                }
                self.stderr.reaped = self.child.try_wait()?.is_some();
                let delay = if self.stderr.reaped { DRAIN } else { SAMPLE };
                self.stderr.next_sample = Instant::now() + delay;
                let event = self.stderr.tail.lock().unwrap().snapshot();
                return Ok(Some(event.into_iter().collect()));
            }
            line = self.output.next_line() => line,
        };
        // EOF and oversized records end this channel. Pi tolerates non-UTF8 records.
        Ok(record
            .ok()
            .flatten()
            .map(|line| self.line(store, id, &line)))
    }

    pub(super) async fn finish_exit(&mut self) -> Result<Vec<Effect>> {
        self.output.close_input();
        // Give normal exits a chance to report their code. A child that has
        // closed stdout can no longer answer a protocol interrupt.
        let status = match timeout(Duration::from_millis(250), self.child.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                self.child.start_kill()?;
                timeout(SAMPLE, self.child.wait()).await??
            }
        };
        let mut effects: Vec<_> = self.stderr.finish().await.into_iter().collect();
        let code = status.code().unwrap_or(-1);
        #[cfg(unix)]
        let code = if self.claude {
            use std::os::unix::process::ExitStatusExt;
            status.signal().map_or(code, |n| -n)
        } else {
            code
        };
        let evidence = self.stderr.tail.lock().unwrap().claude;
        effects.extend(self.adapter.exit_with_evidence(code, "", evidence));
        Ok(effects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, duplex};

    #[tokio::test]
    async fn record_limit_counts_bytes_and_never_resynchronizes() -> Result<()> {
        for payload in ["ok\r\n💬\n1234\n12345\ntail\n", "ok\r\n💬\n1234\n12345"] {
            for capacity in [1, 5, 128] {
                let guard = Bounded::new(payload.as_bytes(), 4);
                let mut lines = BufReader::with_capacity(capacity, guard).lines();
                for expected in ["ok", "💬", "1234"] {
                    assert_eq!(lines.next_line().await?.as_deref(), Some(expected));
                }
                for _ in 0..2 {
                    let err = lines.next_line().await.unwrap_err();
                    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
                }
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_read_keeps_the_frame_and_its_budget() -> Result<()> {
        for (suffix, fits) in [(b"cd".as_slice(), true), (b"cde".as_slice(), false)] {
            let (mut tx, rx) = duplex(16);
            let mut lines = BufReader::new(Bounded::new(rx, 4)).lines();
            tx.write_all(b"ab").await?;
            assert!(timeout(DRAIN, lines.next_line()).await.is_err());
            tx.write_all(suffix).await?;
            drop(tx);
            if fits {
                assert_eq!(lines.next_line().await?.as_deref(), Some("abcd"));
                assert!(lines.next_line().await?.is_none());
            } else {
                let err = lines.next_line().await.unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            }
        }
        Ok(())
    }

    #[test]
    fn both_relay_keys_are_removed_before_the_provider_frame_is_seen() {
        let keys = ["fixture-alpha".into(), "fixture-beta".into()];
        let frame = r#"{"text":"fixture-alpha fixture-\u0062eta fixture-alpha"}"#;
        assert_eq!(
            without_relay_keys(frame, &keys),
            r#"{"text":"[redacted] [redacted] [redacted]"}"#
        );
        assert_eq!(
            without_relay_keys("malformed fixture-alpha", &keys),
            "malformed [redacted]"
        );
    }

    #[test]
    fn stderr_retains_only_whole_labels_and_forgets_old_lines() {
        let mut tail = Tail::default();
        for _ in 0..HISTORY {
            tail.push(b"random\n");
        }
        tail.push(&[0; LINE]);
        tail.push(b"\n");
        tail.push(&[0; LINE + 1]);
        tail.push(b"\nSynthetic provider fault\xFF\nSynthetic provider ");
        tail.push(b"fault\n");
        assert_eq!(tail.lines.len(), HISTORY);
        assert_eq!(tail.lines[HISTORY - 4], REDACTED);
        assert_eq!(tail.lines[HISTORY - 3], OVERSIZED);
        assert_eq!(tail.lines[HISTORY - 2], REDACTED);
        assert_eq!(tail.lines[HISTORY - 1], FAULT);
        assert!(tail.snapshot().is_some());
        assert!(tail.snapshot().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn claude_refusal_survives_split_reads_and_is_forgotten_on_reuse() {
        let (mut tx, rx) = duplex(3);
        let mut stderr = Stderr::drain(rx, true);
        tx.write_all(b"Error: --dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons\nend")
            .await
            .unwrap();
        let mut adapter = crate::providers::Adapter::new("claude", json!({})).unwrap();
        adapter.begin("synthetic");
        let evidence = stderr.tail.lock().unwrap().claude;
        let rows = adapter.exit_with_evidence(1, "", evidence);
        assert!(matches!(&rows[0], Effect::Event(e)
            if e["error"].as_str().unwrap().contains("other than root")));
        stderr.new_turn();
        tx.write_all(b"private fixture\n").await.unwrap();
        drop(tx);
        let Some(Effect::Event(event)) = stderr.finish().await else {
            panic!("missing diagnostic");
        };
        assert_eq!(event["stderr_tail"], REDACTED);
        adapter.begin("again");
        let evidence = stderr.tail.lock().unwrap().claude;
        let rows = adapter.exit_with_evidence(-15, "", evidence);
        assert!(matches!(&rows[0], Effect::Event(e) if e["error"] == "Process exited (signal 15)"));
    }

    #[tokio::test(start_paused = true)]
    async fn stderr_resets_at_reuse_and_bounds_drain_with_a_writer_open() -> Result<()> {
        let (mut tx, rx) = duplex(4);
        let mut stderr = Stderr::drain(rx, false);
        // Writing another full pipe proves that the reader took the LF.
        tx.write_all(b"Synthetic provider fault\npad!").await?;
        assert!(stderr.tail.lock().unwrap().snapshot().is_some());
        stderr.new_turn();
        tx.write_all(b"unrecognized\n").await?;
        let Some(Effect::Event(event)) = stderr.finish().await else {
            panic!("missing final diagnostic");
        };
        assert_eq!(event["stderr_tail"], REDACTED);
        assert!(tx.write_all(b"no more").await.is_err());
        Ok(())
    }
}
