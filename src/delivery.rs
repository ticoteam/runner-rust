//! Disk-backed streams for a synthetic hub. Each attempt has one ordered publisher
//! and a separate uploader. Only the uploader waits on the network.

pub mod compat;
pub(crate) mod journal;
pub mod notices;
mod pace;

use anyhow::{Result, bail, ensure};
use journal::{Entry, Flight, Journal, Replay};
use pace::{Meter, Pending};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::fmt;
use std::future::{Future, pending};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until};

pub const LIMIT: usize = 100;
pub const BODY_BYTES: usize = 1_800_000;
const QUEUE: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Row {
    // Keep the field order of the old serde_json::Value upload. Recovery
    // may reuse an idempotency key issued by a previous executable.
    pub kind: String,
    pub payload: Value,
    pub seq: u64,
}

impl Row {
    fn visible(&self) -> bool {
        matches!(self.kind.as_str(), "delta" | "message")
    }
}

#[derive(Debug, Clone)]
pub struct Upload {
    pub attempt: String,
    pub key: String,
    pub events: Vec<Row>,
}

#[derive(Debug, Clone, Copy)]
pub enum Receipt {
    Ack(u64),
    TooLarge,
    LegacyDrain,
    Refused,
    Lost,
}

#[derive(Debug)]
pub struct LeaseLost;

impl fmt::Display for LeaseLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("upload lease lost")
    }
}

impl std::error::Error for LeaseLost {}

pub(crate) fn default_upload_retry_ms() -> NonZeroU32 {
    NonZeroU32::new(1000).unwrap()
}

#[derive(Clone)]
pub struct Delivery {
    meter: Meter,
    retry_delay: Duration,
    sample_pi: bool,
}

impl Default for Delivery {
    fn default() -> Self {
        Self::with_retry_ms(default_upload_retry_ms())
    }
}

impl Delivery {
    /// Fixed delay between retryable event upload failures and their next attempt.
    pub fn with_retry_ms(ms: NonZeroU32) -> Self {
        Self {
            meter: Meter::default(),
            retry_delay: Duration::from_millis(ms.get().into()),
            sample_pi: false,
        }
    }

    pub(crate) fn sample_pi(mut self, enabled: bool) -> Self {
        self.sample_pi = enabled;
        self
    }

    /// Only for the comparative workload in examples/pace.rs.
    #[doc(hidden)]
    pub fn benchmark_fixed() -> Self {
        let mut d = Self::default();
        d.meter.fixed = true;
        d
    }

    pub fn active(&self) -> usize {
        self.meter.active()
    }

    pub fn window(&self) -> Duration {
        self.meter.window()
    }

    /// An independent marker lets a renewal fence a cancelled publisher even
    /// while its last disk transaction still owns the journal descriptor.
    pub fn retire(&self, root: &Path, attempt: &str) -> Result<()> {
        crate::hub::segment(attempt)?;
        let folder = root.join("delivery");
        ensure!(!folder.is_symlink());
        std::fs::create_dir_all(&folder)?;
        let file = folder.join(format!("{attempt}.lost"));
        if !file.try_exists()? {
            std::fs::File::create_new(file)?.sync_all()?;
        }
        #[cfg(unix)]
        std::fs::File::open(folder)?.sync_all()?;
        Ok(())
    }

    /// Open one attempt in a private state directory, inside a Tokio runtime.
    /// Transport errors are retryable. Return a Receipt for protocol responses.
    pub fn start<F, Fut>(&self, root: impl AsRef<Path>, attempt: &str, post: F) -> Result<Stream>
    where
        F: Fn(Upload) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Receipt>> + Send,
    {
        let (journal, state) = Journal::open(root.as_ref(), attempt)?;
        let dir = root.as_ref().join("delivery");
        if state.retired
            || dir.join(format!("{attempt}.lost")).try_exists()?
            || dir.join(format!("{attempt}.refused")).try_exists()?
        {
            return Err(LeaseLost.into());
        }
        let (send, recv) = mpsc::channel(QUEUE);
        let writer = Writer {
            journal: journal.clone(),
            last: state.end(),
            send,
        };
        let lost = Arc::new(AtomicBool::new(false));
        let pump = Pump {
            journal,
            attempt: attempt.to_owned(),
            meter: self.meter.clone(),
            retry_delay: self.retry_delay,
            sample_pi: self.sample_pi,
            lost: lost.clone(),
        };
        let (stop, stopped) = oneshot::channel();
        Ok(Stream {
            writer: Some(Arc::new(Mutex::new(writer))),
            worker: tokio::spawn(async move { pump.run(state, recv, stopped, post).await }),
            stop: Some(stop),
            lost,
        })
    }

    /// Restart recovery is ordered per attempt. A retired lease cannot publish
    /// further rows. Keep its log for inspection and continue with the next one.
    pub async fn recover<F, Fut>(&self, root: impl AsRef<Path>, post: F) -> Result<()>
    where
        F: Fn(Upload) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Receipt>> + Send,
    {
        let root = root.as_ref();
        let post = Arc::new(post);
        for id in journal::attempts(root)? {
            let post = post.clone();
            let result = match self.start(root, &id, move |upload| post(upload)) {
                Ok(stream) => stream.finish().await,
                Err(err) => Err(err),
            };
            if let Err(err) = result
                && !err.is::<LeaseLost>()
            {
                return Err(err);
            }
        }
        Ok(())
    }
}

enum Command {
    Rows(Vec<Row>, Instant),
    Flush(oneshot::Sender<u64>),
}

struct Writer {
    journal: Journal,
    last: u64,
    send: mpsc::Sender<Command>,
}

pub struct Stream {
    writer: Option<Arc<Mutex<Writer>>>,
    worker: JoinHandle<Result<u64>>,
    stop: Option<oneshot::Sender<()>>,
    lost: Arc<AtomicBool>,
}

impl Stream {
    fn closed(&self) -> anyhow::Error {
        if self.lost.load(Ordering::Acquire) {
            LeaseLost.into()
        } else {
            anyhow::anyhow!("event upload stopped")
        }
    }

    pub async fn append(&self, kind: &str, payload: Value) -> Result<u64> {
        self.append_batch(vec![(kind.to_owned(), payload)]).await
    }

    /// One atomic group of up to 100 events. Reserve bounded capacity *before*
    /// committing. The commit owns the writer lock through enqueue, so cancelling
    /// the caller mid-fsync cannot leave a sequence hole.
    pub async fn append_batch(&self, events: Vec<(String, Value)>) -> Result<u64> {
        Ok(self.append_timed(events).await?.0)
    }

    /// Return the exact publication timestamp after fsync, before waking the
    /// uploader. Measuring when the producer resumes could understate latency.
    pub async fn append_timed(&self, events: Vec<(String, Value)>) -> Result<(u64, Instant)> {
        ensure!(
            (1..=LIMIT).contains(&events.len()),
            "invalid event batch length"
        );
        let mut writer = self.writer.as_ref().unwrap().clone().lock_owned().await;
        let permit = writer
            .send
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| self.closed())?;
        if self.lost.load(Ordering::Acquire) {
            return Err(LeaseLost.into());
        }
        tokio::task::spawn_blocking(move || {
            let mut last = writer.last;
            let mut rows = Vec::with_capacity(events.len());
            for (kind, payload) in events {
                last = last
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("sequence exhausted"))?;
                rows.push(Row {
                    seq: last,
                    kind,
                    payload,
                });
            }
            let entry = Entry::Append(rows);
            writer.journal.commit(&entry)?;
            writer.last = last;
            let Entry::Append(rows) = entry else {
                unreachable!()
            };
            let committed = Instant::now();
            permit.send(Command::Rows(rows, committed));
            Ok((last, committed))
        })
        .await?
    }

    /// Wait for acknowledgments through everything recorded before this call.
    pub async fn flush(&self) -> Result<u64> {
        let (tx, rx) = oneshot::channel();
        {
            let writer = self.writer.as_ref().unwrap().lock().await;
            writer
                .send
                .send(Command::Flush(tx))
                .await
                .map_err(|_| self.closed())?;
        }
        rx.await.map_err(|_| self.closed())
    }

    /// End appends and release the uploader from pacing. The final sequence
    /// is then fixed, so a caller can save it while the last rows are sent.
    pub async fn close(mut self) -> Draining {
        let writer = self.writer.take().unwrap();
        // An append whose caller was cancelled still holds this lock.
        let last = writer.lock().await.last;
        drop(writer);
        Draining { stream: self, last }
    }

    pub async fn finish(mut self) -> Result<u64> {
        self.writer.take();
        (&mut self.worker).await?
    }

    /// Stop without draining. Unacknowledged rows survive for recovery.
    pub async fn abort(mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.writer.take();
        let _ = (&mut self.worker).await;
    }
}

/// A stream that accepts no more rows. Dropping it stops the upload and
/// leaves unacknowledged rows for recovery, like an open stream.
#[must_use = "dropping this stops the upload"]
pub struct Draining {
    stream: Stream,
    last: u64,
}

impl Draining {
    pub fn last_seq(&self) -> u64 {
        self.last
    }

    /// Wait until the hub has acknowledged every row.
    pub async fn finish(self) -> Result<()> {
        let ack = self.stream.finish().await?;
        ensure!(ack == self.last, "upload ended before the last event");
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Dropping a JoinHandle alone detaches the task. A cancelled owner must
        // instead stop producing traffic, including during a retry or stuck post.
        self.worker.abort();
    }
}

struct Pump {
    journal: Journal,
    attempt: String,
    meter: Meter,
    retry_delay: Duration,
    sample_pi: bool,
    lost: Arc<AtomicBool>,
}

impl Pump {
    async fn run<F, Fut>(
        self,
        replay: Replay,
        mut input: mpsc::Receiver<Command>,
        mut stop: oneshot::Receiver<()>,
        post: F,
    ) -> Result<u64>
    where
        F: Fn(Upload) -> Fut,
        Fut: Future<Output = Result<Receipt>>,
    {
        let mut clock = self.meter.track();
        let mut ack = replay.ack;
        let mut shown = replay.shown;
        let mut flight = replay.flight;
        let mut snapshot = replay.end();
        let mut queue: VecDeque<_> = replay
            .rows
            .into_iter()
            .map(|row| Pending::new(row, Instant::now()))
            .collect();
        let mut barrier: Option<oneshot::Sender<u64>> = None;
        let mut done = false;
        let mut cap = LIMIT;
        loop {
            if queue.is_empty() && (done || barrier.is_some()) {
                // Acknowledgments are written without a sync. Make the last
                // one durable before a caller settles anything on it.
                self.journal.sync().await?;
                if let Some(tx) = barrier.take() {
                    let _ = tx.send(ack);
                }
                if done {
                    return Ok(ack);
                }
            }
            // Incorporate writes committed during an in-flight upload. Stop at
            // a barrier so later writes cannot starve a concurrent flush.
            while !done && barrier.is_none() && queue.len() < LIMIT {
                match input.try_recv() {
                    Ok(Command::Rows(rows, written)) => {
                        queue.extend(rows.into_iter().map(|r| Pending::new(r, written)));
                    }
                    Ok(Command::Flush(tx)) => barrier = Some(tx),
                    Err(mpsc::error::TryRecvError::Disconnected) => done = true,
                    Err(mpsc::error::TryRecvError::Empty) => break,
                }
            }
            if queue.is_empty() && (done || barrier.is_some()) {
                continue;
            }
            let now = Instant::now();
            let due = if queue.is_empty() {
                clock.idle_until(now)
            } else {
                Some(clock.due(&queue, shown, now))
            };
            let force = done || barrier.is_some() || ack < snapshot;
            if queue.is_empty() || (!force && due.is_some_and(|t| t > now)) {
                let timer = async {
                    if let Some(deadline) = due {
                        sleep_until(deadline).await
                    } else {
                        pending::<()>().await
                    }
                };
                tokio::select! {
                    biased;
                    _ = &mut stop => return Ok(ack),
                    _ = timer => {}
                    command = input.recv() => match command {
                        Some(Command::Rows(rows, written)) => {
                            queue.extend(rows.into_iter().map(|row| Pending::new(row, written)));
                        }
                        Some(Command::Flush(tx)) => barrier = Some(tx),
                        None => done = true,
                    }
                }
                continue;
            }
            if ack >= snapshot {
                snapshot = queue.back().unwrap().row.seq;
                cap = LIMIT;
            }
            let range = match flight {
                Some(range) => range,
                None => {
                    let last = fitting(&queue, cap, snapshot);
                    let range = Flight {
                        last,
                        legacy: false,
                    };
                    self.journal.mark(Entry::Sending(range)).await?;
                    flight = Some(range);
                    range
                }
            };
            let mut events = Vec::new();
            for event in queue.iter().take_while(|p| p.row.seq <= range.last) {
                let mut row = event.row.clone();
                if range.legacy
                    && let Some(obj) = row.payload.as_object_mut()
                {
                    obj.remove("planned_drain");
                }
                events.push(row);
            }
            let key = format!("events:{}:{}:{}", self.attempt, ack + 1, range.last);
            let upload = Upload {
                attempt: self.attempt.clone(),
                key,
                events,
            };
            // Correlate only numbered fixture rows with the hosted Python
            // workload. Emit after HTTP so logging is outside the measured send.
            let wall = self.sample_pi.then(std::time::SystemTime::now);
            let start = Instant::now();
            let result = tokio::select! {
                biased;
                _ = &mut stop => return Ok(ack),
                result = post(upload) => result,
            };
            self.meter.sample(start.elapsed());
            if let Some(wall) = wall
                && let Ok(stamp) = wall.duration_since(std::time::UNIX_EPOCH)
                && let Some(job) = self
                    .attempt
                    .strip_prefix("job")
                    .and_then(|id| id.parse::<u32>().ok())
            {
                let ages: Vec<_> = queue
                    .iter()
                    .take_while(|p| p.row.seq <= range.last)
                    .filter(|p| matches!(p.row.kind.as_str(), "delta" | "tool"))
                    .map(|p| {
                        (
                            p.row.seq,
                            start.saturating_duration_since(p.written).as_nanos(),
                        )
                    })
                    .collect();
                if !ages.is_empty() {
                    println!("PACE {}", serde_json::json!([job, stamp.as_nanos(), ages]));
                }
            }
            match result {
                Err(_) => {
                    tokio::select! {
                        _ = &mut stop => return Ok(ack),
                        _ = sleep(self.retry_delay) => {}
                    }
                }
                Ok(Receipt::Refused) => bail!("hub refused event stream"),
                Ok(Receipt::Lost) => {
                    self.lost.store(true, Ordering::Release);
                    self.journal.mark(Entry::Retired).await?;
                    return Err(LeaseLost.into());
                }
                Ok(Receipt::TooLarge) => {
                    ensure!(range.last > ack + 1, "single event exceeds hub limit");
                    cap = ((range.last - ack) / 2) as usize;
                    flight = None;
                }
                Ok(Receipt::LegacyDrain) => {
                    let planned = queue
                        .iter()
                        .take_while(|p| p.row.seq <= range.last)
                        .any(|p| p.row.payload.get("planned_drain").is_some());
                    if range.legacy || !planned {
                        bail!("hub refused event payload");
                    }
                    let stripped = Flight {
                        legacy: true,
                        ..range
                    };
                    self.journal.mark(Entry::Sending(stripped)).await?;
                    flight = Some(stripped);
                }
                Ok(Receipt::Ack(seq)) => {
                    ensure!(
                        seq > ack && seq <= range.last,
                        "acknowledgment outside sent range"
                    );
                    self.journal.acknowledge(seq).await?;
                    while queue.front().is_some_and(|p| p.row.seq <= seq) {
                        shown |= queue.pop_front().unwrap().row.visible();
                    }
                    ack = seq;
                    flight = None;
                    clock.posted();
                }
            }
        }
    }
}

fn fitting(queue: &VecDeque<Pending>, cap: usize, snapshot: u64) -> u64 {
    let mut size = br#"{"events":[]}"#.len();
    let mut last = queue[0].row.seq;
    for (i, event) in queue.iter().take(cap).enumerate() {
        if event.row.seq > snapshot {
            break;
        }
        size += event.size() + usize::from(i != 0);
        if size > BODY_BYTES && i > 0 {
            break;
        }
        last = event.row.seq;
    }
    last
}
