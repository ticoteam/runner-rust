//! Pipe ownership stays with the Worker, including while it is parked.
use super::{Effect, Store, Worker};
use crate::lifecycle::SessionOutput;
use anyhow::{Context, Result};
use serde_json::json;
use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, ReadBuf},
    process::{Child, ChildStdout},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};

const FRAME: usize = 64 * 1024 * 1024;
const DRAIN: Duration = Duration::from_millis(100);
const SAMPLE: Duration = Duration::from_secs(1);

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

pub(super) type Output = SessionOutput<BufReader<Bounded<ChildStdout>>>;

// The synthetic children have a closed vocabulary. Match whole lines
// without retaining raw stderr, even temporarily between read calls.
const FAULT: &str = "Synthetic provider fault";
const OVERSIZED: &str = "[oversized stderr line omitted]";
const REDACTED: &str = "[redacted]";
const HISTORY: usize = 200;
const LINE: usize = 8192;

#[derive(Default)]
struct Tail {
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
    fn drain(mut reader: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let tail = Arc::new(Mutex::new(Tail::default()));
        let sink = tail.clone();
        let task = tokio::spawn(async move {
            let mut buf = [0; 4096];
            while let Ok(n) = reader.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().push(&buf[..n]);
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

pub(super) fn pipes(child: &mut Child, runtime: &str) -> Result<(Output, Stderr)> {
    let stdout = child.stdout.take().context("missing provider stdout")?;
    let stderr = child.stderr.take().context("missing provider stderr")?;
    let reader = BufReader::new(Bounded::new(stdout, FRAME));
    let output = if runtime == "pi" {
        SessionOutput::pi(reader)
    } else {
        SessionOutput::new(reader.lines(), runtime)
    };
    Ok((output, Stderr::drain(stderr)))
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
        // Run outside the read select. Dropping a pending wait closes stdin.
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
        effects.extend(self.adapter.exit(status.code().unwrap_or(-1), ""));
        Ok(effects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, duplex};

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
    async fn stderr_resets_at_reuse_and_bounds_drain_with_a_writer_open() -> Result<()> {
        let (mut tx, rx) = duplex(4);
        let mut stderr = Stderr::drain(rx);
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
