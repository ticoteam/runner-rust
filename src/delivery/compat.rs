//! Read the shared SQLite outbox contract from an explicitly marked, quiescent
//! synthetic fixture. The experiment never discovers an installation, opens a
//! user database, or writes completion status back to the source fixture.

use super::Row;
use super::journal::{Entry, Journal};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub const MARKER: &str = "runner-rust synthetic SQLite v1";

#[derive(Debug, Clone)]
pub struct Completion {
    pub attempt: String,
    pub body: Value,
    pub key: String,
}

fn regular(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_file(), "expected regular fixture file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.nlink() == 1, "linked fixture");
    }
    Ok(())
}

fn fixture(root: &Path) -> Result<Option<PathBuf>> {
    let dir = root.join("legacy-fixture");
    let marker = dir.join("SYNTHETIC");
    if !marker.try_exists()? {
        return Ok(None);
    }
    let temp = std::env::temp_dir().canonicalize()?;
    let resolved = root.canonicalize()?;
    ensure!(
        resolved.starts_with(&temp)
            && resolved != temp
            && !root.is_symlink()
            && !dir.is_symlink()
            && !root.join("delivery").is_symlink(),
        "expected temporary fixture"
    );
    regular(&marker)?;
    ensure!(
        fs::metadata(&marker)?.len() < 128 && fs::read_to_string(marker)?.trim_end() == MARKER,
        "invalid fixture marker"
    );
    let db = dir.join("runner.sqlite");
    regular(&db)?;
    for name in [
        "runner.sqlite-shm",
        "runner.sqlite-wal",
        "runner.sqlite-journal",
    ] {
        let sidecar = dir.join(name);
        if sidecar.try_exists()? || sidecar.is_symlink() {
            regular(&sidecar)?;
        }
    }
    Ok(Some(db))
}

struct Snapshot {
    completion: Completion,
    ack: u64,
    rows: Vec<Row>,
}

fn read(db: &Path) -> Result<Vec<Snapshot>> {
    let mut conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
    let tx = conn.transaction()?;
    let mut attempts = tx.prepare(
        "SELECT id, completion, ack FROM attempts
         WHERE phase NOT IN ('synced', 'historical') ORDER BY rowid",
    )?;
    let mut events = tx.prepare(
        "SELECT seq, kind, payload FROM events WHERE attempt_id=?1 AND seq>?2 ORDER BY seq",
    )?;
    let mut snapshots = Vec::new();
    let mut input = attempts.query([])?;
    while let Some(attempt) = input.next()? {
        let id: String = attempt.get(0)?;
        crate::hub::segment(&id)?;
        let saved: Option<String> = attempt.get(1)?;
        let cursor: i64 = attempt.get(2)?;
        let ack = u64::try_from(cursor)?;
        let mut pending = events.query(rusqlite::params![id, cursor])?;
        let mut last = ack;
        let mut rows = Vec::new();
        while let Some(event) = pending.next()? {
            let seq = u64::try_from(event.get::<_, i64>(0)?)?;
            ensure!(seq == last + 1, "fixture event gap");
            let kind: String = event.get(1)?;
            let payload = serde_json::from_str(&event.get::<_, String>(2)?)?;
            rows.push(Row { seq, kind, payload });
            last = seq;
        }
        let body = match saved {
            Some(s) => serde_json::from_str(&s)?,
            None => json!({
                "outcome":"interrupted", "text":"Runner restarted during execution", "last_seq":last
            }),
        };
        ensure!(
            body.is_object() && body["last_seq"].as_u64() == Some(last),
            "inconsistent completion"
        );
        let key = format!("complete:{id}");
        snapshots.push(Snapshot {
            completion: Completion {
                attempt: id,
                body,
                key,
            },
            ack,
            rows,
        });
    }
    Ok(snapshots)
}

/// Call before Delivery::recover. Each attempt becomes one atomic journal
/// transaction. Reimport after a crash preserves the *native* in-flight cursor,
/// even if the SQLite snapshot still has an older ack.
pub fn import_fixture(root: impl AsRef<Path>) -> Result<Vec<Completion>> {
    let root = root.as_ref();
    let Some(path) = fixture(root)? else {
        return Ok(vec![]);
    };
    let snapshots = read(&path)?;
    let mut output = Vec::new();
    for Snapshot {
        completion,
        ack,
        rows,
    } in snapshots
    {
        if retired(root, &completion.attempt)? {
            continue;
        }
        let store = crate::state::Store(root.to_owned());
        ensure!(
            !store.pending(&completion.attempt)?.try_exists()?
                && !store.done(&completion.attempt)?.try_exists()?,
            "native attempt already exists"
        );
        let bytes = serde_json::to_vec(&(ack, &rows, &completion.body))?;
        let fingerprint = format!("{:x}", Sha256::digest(bytes));
        let (journal, replay) = Journal::open(root, &completion.attempt)?;
        if let Some(prior) = replay.fingerprint {
            ensure!(prior == fingerprint, "fixture changed after import");
            if replay.retired || replay.complete {
                continue;
            }
        } else {
            ensure!(
                replay.end() == 0 && !replay.retired,
                "native attempt already exists"
            );
            journal.commit(&Entry::Import {
                ack,
                fingerprint,
                rows,
            })?;
        }
        output.push(completion);
    }
    Ok(output)
}

fn retired(root: &Path, attempt: &str) -> Result<bool> {
    let folder = root.join("delivery");
    Ok(folder.join(format!("{attempt}.lost")).try_exists()?
        || folder.join(format!("{attempt}.refused")).try_exists()?)
}

/// Call only after the synthetic hub has accepted the saved completion.
pub fn complete(root: impl AsRef<Path>, attempt: &str) -> Result<()> {
    let root = root.as_ref();
    ensure!(fixture(root)?.is_some(), "missing synthetic fixture");
    let (journal, replay) = Journal::open(root, attempt)?;
    ensure!(
        replay.fingerprint.is_some()
            && replay.rows.is_empty()
            && !replay.retired
            && !retired(root, attempt)?,
        "imported attempt has undelivered rows"
    );
    if !replay.complete {
        journal.commit(&Entry::Completed)?;
    }
    Ok(())
}
