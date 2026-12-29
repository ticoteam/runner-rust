//! One append-only log per attempt. Newline terminates one complete transaction.
//! Replay discards only an unterminated suffix and rejects malformed complete records.

use super::Row;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Flight {
    pub last: u64,
    pub legacy: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Entry {
    Import {
        ack: u64,
        fingerprint: String,
        rows: Vec<Row>,
    },
    Completed,
    Append(Vec<Row>),
    Sending(Flight),
    Ack(u64),
    Retired,
}

#[derive(Default)]
pub(crate) struct Replay {
    pub fingerprint: Option<String>,
    pub complete: bool,
    pub rows: VecDeque<Row>,
    pub ack: u64,
    pub flight: Option<Flight>,
    pub shown: bool,
    pub retired: bool,
}

impl Replay {
    pub fn end(&self) -> u64 {
        self.rows.back().map_or(self.ack, |r| r.seq)
    }

    pub(crate) fn apply(&mut self, entry: Entry) -> Result<()> {
        match entry {
            Entry::Import {
                ack,
                fingerprint,
                rows,
            } => {
                ensure!(
                    self.end() == 0 && self.fingerprint.is_none(),
                    "repeated import"
                );
                self.ack = ack;
                self.fingerprint = Some(fingerprint);
                self.apply(Entry::Append(rows))?;
            }
            Entry::Completed => {
                ensure!(
                    self.fingerprint.is_some() && self.rows.is_empty(),
                    "premature completion"
                );
                self.complete = true;
            }
            Entry::Append(rows) => {
                // A local write may have raced with a lease-loss response.
                for row in rows {
                    ensure!(
                        self.end().checked_add(1) == Some(row.seq),
                        "event sequence gap"
                    );
                    self.rows.push_back(row);
                }
            }
            Entry::Sending(flight) => {
                ensure!(
                    self.ack < flight.last
                        && flight.last <= self.end()
                        && flight.last - self.ack <= super::LIMIT as u64,
                    "invalid upload range"
                );
                self.flight = Some(flight);
            }
            Entry::Ack(seq) => {
                ensure!(
                    self.flight.is_some_and(|f| seq > self.ack && seq <= f.last),
                    "invalid local acknowledgment"
                );
                while self.rows.front().is_some_and(|row| row.seq <= seq) {
                    self.shown |= self.rows.pop_front().unwrap().visible();
                }
                self.ack = seq;
                self.flight = None;
            }
            Entry::Retired => self.retired = true,
        }
        Ok(())
    }
}

struct Log {
    file: File,
    /// The page cache holds records that no sync has covered yet.
    dirty: bool,
}

#[derive(Clone)]
pub(super) struct Journal(Arc<Mutex<Option<Log>>>);

fn valid(attempt: &str) -> bool {
    !attempt.is_empty()
        && attempt.len() <= 192
        && attempt != "."
        && attempt != ".."
        && attempt
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn path(root: &Path, attempt: &str) -> Result<PathBuf> {
    ensure!(valid(attempt), "invalid attempt id");
    let path = root.join("delivery").join(format!("{attempt}.jsonl"));
    ensure!(!path.is_symlink(), "unexpected delivery log symlink");
    Ok(path)
}

/// The records before any unterminated suffix, and where that suffix starts.
struct Prefix {
    state: Replay,
    torn: Option<u64>,
}

fn replay(input: &mut impl BufRead) -> Result<Prefix> {
    let mut state = Replay::default();
    let mut line = vec![];
    let mut good = 0;
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(Prefix { state, torn: None });
        }
        if line.last() != Some(&b'\n') {
            let torn = Some(good);
            return Ok(Prefix { state, torn });
        }
        state.apply(serde_json::from_slice(&line)?)?;
        good += line.len() as u64;
    }
}

/// The last sequence the hub accepted. This reads without the log's lock,
/// which a cancelled publisher can still hold. An answer it has yet to record
/// is then missing, so the result never exceeds what the hub accepted.
pub(crate) fn acknowledged(root: &Path, attempt: &str) -> Result<u64> {
    let file = match File::open(path(root, attempt)?) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    Ok(replay(&mut BufReader::new(file))?.state.ack)
}

pub(super) fn attempts(root: &Path) -> Result<Vec<String>> {
    let dir = root.join("delivery");
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        if let Some(id) = item
            .file_name()
            .to_str()
            .and_then(|s| s.strip_suffix(".jsonl"))
        {
            ensure!(
                valid(id) && item.file_type()?.is_file(),
                "unexpected delivery log"
            );
            ids.push(id.to_owned());
        }
    }
    ids.sort_unstable();
    Ok(ids)
}

impl Journal {
    pub fn open(root: &Path, attempt: &str) -> Result<(Self, Replay)> {
        let path = path(root, attempt)?;
        let dir = root.join("delivery");
        fs::create_dir_all(&dir)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;
        file.try_lock().context("delivery log unavailable")?;
        #[cfg(unix)]
        {
            File::open(&dir)?.sync_all()?;
            File::open(root)?.sync_all()?;
        }
        let Prefix { state, torn } = replay(&mut BufReader::new(&file))?;
        if let Some(good) = torn {
            file.set_len(good)?;
            file.sync_data()?;
        }
        // A previous process may have exited after writing the final ack
        // but before the finish barrier. With no rows left, no new upload
        // range will sync it for us.
        let dirty = state.ack > 0 && state.rows.is_empty() && torn.is_none();
        let log = Log { file, dirty };
        Ok((Self(Arc::new(Mutex::new(Some(log)))), state))
    }

    /// Once an I/O error leaves an uncertain tail, the file must be reopened and
    /// replayed before another record may follow it.
    pub fn commit(&self, entry: &Entry) -> Result<()> {
        self.write(entry, true)
    }

    fn write(&self, entry: &Entry, durable: bool) -> Result<()> {
        let mut bytes = serde_json::to_vec(entry)?;
        bytes.push(b'\n');
        self.with(|log| {
            log.file.write_all(&bytes)?;
            if durable {
                log.file.sync_data()?;
            }
            // One sync covers every earlier record in this file.
            log.dirty = !durable;
            Ok(())
        })
    }

    fn with(&self, change: impl FnOnce(&mut Log) -> Result<()>) -> Result<()> {
        let mut guard = self.0.lock().unwrap();
        let mut log = guard
            .take()
            .ok_or_else(|| anyhow::anyhow!("journal closed"))?;
        change(&mut log)?;
        *guard = Some(log);
        Ok(())
    }

    pub async fn mark(&self, entry: Entry) -> Result<()> {
        let log = self.clone();
        tokio::task::spawn_blocking(move || log.commit(&entry)).await?
    }

    /// Record an acknowledgment without waiting for storage. It survives a
    /// killed process. Losing it with the machine only repeats the persisted
    /// range under the same key. Any later commit or `sync` makes it durable.
    pub async fn acknowledge(&self, seq: u64) -> Result<()> {
        let log = self.clone();
        tokio::task::spawn_blocking(move || log.write(&Entry::Ack(seq), false)).await?
    }

    pub async fn sync(&self) -> Result<()> {
        let log = self.clone();
        tokio::task::spawn_blocking(move || {
            log.with(|log| {
                if log.dirty {
                    log.file.sync_data()?;
                    log.dirty = false;
                }
                Ok(())
            })
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dirty(journal: &Journal) -> bool {
        journal.0.lock().unwrap().as_ref().unwrap().dirty
    }

    #[tokio::test]
    async fn an_acknowledgment_waits_for_the_next_commit_or_sync() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (journal, _) = Journal::open(root.path(), "a")?;
        let row = |seq| Row {
            seq,
            kind: "delta".into(),
            payload: json!({"text":"x"}),
        };
        let sending = |last| {
            Entry::Sending(Flight {
                last,
                legacy: false,
            })
        };
        journal.commit(&Entry::Append(vec![row(1)]))?;
        journal.mark(sending(1)).await?;
        assert!(!dirty(&journal));
        journal.acknowledge(1).await?;
        assert!(dirty(&journal));
        journal.commit(&Entry::Append(vec![row(2)]))?;
        assert!(!dirty(&journal));
        journal.mark(sending(2)).await?;
        journal.acknowledge(2).await?;
        journal.sync().await?;
        assert!(!dirty(&journal));
        drop(journal);
        let (reopened, replay) = Journal::open(root.path(), "a")?;
        assert_eq!(replay.ack, 2);
        assert!(replay.rows.is_empty() && replay.flight.is_none());
        assert!(dirty(&reopened));
        reopened.sync().await?;
        assert!(!dirty(&reopened));
        Ok(())
    }
}
