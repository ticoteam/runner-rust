//! One append-only log per attempt. Newline terminates one complete transaction.
//! Replay discards only an unterminated suffix and rejects malformed complete records.

use super::Row;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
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

#[derive(Clone)]
pub(super) struct Journal(Arc<Mutex<Option<File>>>);

fn valid(attempt: &str) -> bool {
    !attempt.is_empty()
        && attempt.len() <= 192
        && attempt != "."
        && attempt != ".."
        && attempt
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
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
        ensure!(valid(attempt), "invalid attempt id");
        let dir = root.join("delivery");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{attempt}.jsonl"));
        ensure!(!path.is_symlink(), "unexpected delivery log symlink");
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;
        file.try_lock()
            .map_err(|_| anyhow::anyhow!("delivery log unavailable"))?;
        #[cfg(unix)]
        {
            File::open(&dir)?.sync_all()?;
            File::open(root)?.sync_all()?;
        }
        let mut state = Replay::default();
        let mut input = BufReader::new(&mut file);
        let mut line = vec![];
        let mut good = 0;
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if line.last() != Some(&b'\n') {
                input.get_mut().set_len(good)?;
                input.get_mut().sync_data()?;
                break;
            }
            state.apply(serde_json::from_slice(&line)?)?;
            good += line.len() as u64;
        }
        Ok((Self(Arc::new(Mutex::new(Some(file)))), state))
    }

    /// Once an I/O error leaves an uncertain tail, the file must be reopened and
    /// replayed before another record may follow it.
    pub fn commit(&self, entry: &Entry) -> Result<()> {
        let mut bytes = serde_json::to_vec(entry)?;
        bytes.push(b'\n');
        let mut guard = self.0.lock().unwrap();
        let mut file = guard
            .take()
            .ok_or_else(|| anyhow::anyhow!("journal closed"))?;
        file.write_all(&bytes)?;
        file.sync_data()?;
        *guard = Some(file);
        Ok(())
    }

    pub async fn mark(&self, entry: Entry) -> Result<()> {
        let log = self.clone();
        tokio::task::spawn_blocking(move || log.commit(&entry)).await?
    }
}
