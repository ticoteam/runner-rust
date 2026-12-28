//! Best-effort maintenance after durable settlement. A native completion has
//! two file witnesses in addition to its projection in the shared database.
use anyhow::Result;
use rusqlite::Connection;

pub(crate) fn shrink(db: &Connection) -> Result<()> {
    let pages = |name: &str| db.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
    if pages("freelist_count")? > pages("page_count")? / 2 {
        db.execute_batch("VACUUM")?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn prune(_: &crate::state::Store, _: &mut Connection) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
pub(crate) use unix::prune;

#[cfg(unix)]
mod unix {
    use crate::{
        delivery::journal::{Entry, Replay},
        hub::segment,
        state::{self, Store},
    };
    use anyhow::{Result, ensure};
    use rusqlite::{Connection, TransactionBehavior, params};
    use serde_json::Value;
    use std::{
        ffi::CString,
        fs::File,
        io::{self, BufRead, BufReader, ErrorKind},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
    };

    const KEEP: i64 = 200;
    const BATCH: usize = 3;

    // Resolve just one validated component beneath an open directory. In
    // particular a replaced delivery/ or done/ cannot redirect an unlink.
    fn child(dir: &File, name: &str, flags: i32) -> io::Result<File> {
        let name = CString::new(name)?;
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: the borrowed directory and the NUL-terminated name live
        // through openat. No caller passes O_CREAT.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a fresh descriptor now owned by this File.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn absent(dir: &File, name: &str) -> bool {
        child(dir, name, libc::O_RDONLY).is_err_and(|err| err.kind() == ErrorKind::NotFound)
    }

    struct Witness {
        name: String,
        file: File,
    }

    impl Drop for Witness {
        fn drop(&mut self) {
            // A concurrently spawned child can hold the same open file
            // description until exec. Release at the end of inspection,
            // even if another descriptor extends the file's lifetime.
            let _ = self.file.unlock();
        }
    }

    impl Witness {
        fn open(dir: &File, name: String) -> Result<Self> {
            let file = child(dir, &name, libc::O_RDONLY)?;
            let meta = file.metadata()?;
            ensure!(meta.is_file() && meta.nlink() == 1);
            file.try_lock()?;
            Ok(Self { name, file })
        }

        fn remove(&self, dir: &File) -> Result<()> {
            let current = child(dir, &self.name, libc::O_RDONLY)?.metadata()?;
            let held = self.file.metadata()?;
            ensure!(
                current.nlink() == 1 && current.dev() == held.dev() && current.ino() == held.ino()
            );
            let name = CString::new(self.name.as_str())?;
            // SAFETY: name is a single checked component. The descriptor is
            // still open. Flags zero only unlinks a non-directory entry.
            if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
            dir.sync_all()?;
            Ok(())
        }
    }

    struct Directories {
        pending: File,
        done: File,
        delivery: File,
    }

    struct Finished {
        id: String,
        done: Witness,
        journal: Witness,
        body: String,
        ack: i64,
    }

    impl Directories {
        fn open(store: &Store) -> Result<Self> {
            let root = state::temporary(&store.0)?;
            ensure!(root == store.0 && root.ends_with("runner-state"));
            let dir = File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(root)?;
            Ok(Self {
                pending: child(&dir, "pending", libc::O_DIRECTORY)?,
                done: child(&dir, "done", libc::O_DIRECTORY)?,
                delivery: child(&dir, "delivery", libc::O_DIRECTORY)?,
            })
        }

        fn inspect(&self, id: String) -> Result<Finished> {
            segment(&id)?;
            let name = format!("{id}.json");
            ensure!(absent(&self.pending, &name));
            ensure!(absent(&self.delivery, &format!("{id}.lost")));
            let done = Witness::open(&self.done, name)?;
            let completion: Value = serde_json::from_reader(&done.file)?;
            let journal = Witness::open(&self.delivery, format!("{id}.jsonl"))?;

            // Journal::open repairs a torn suffix. Maintenance must instead
            // keep all evidence intact, even an incomplete final line.
            let mut input = BufReader::new(&journal.file);
            let mut line = Vec::new();
            let mut replay = Replay::default();
            while input.read_until(b'\n', &mut line)? != 0 {
                ensure!(line.last() == Some(&b'\n'));
                let entry: Entry = serde_json::from_slice(&line)?;
                ensure!(matches!(
                    entry,
                    Entry::Append(_) | Entry::Sending(_) | Entry::Ack(_)
                ));
                // Serde may otherwise silently discard unrecognized fields.
                ensure!(serde_json::to_vec(&entry)?.as_slice() == &line[..line.len() - 1]);
                replay.apply(entry)?;
                line.clear();
            }
            ensure!(replay.flight.is_none() && replay.rows.is_empty());
            ensure!(completion["last_seq"].as_u64() == Some(replay.ack));
            ensure!(matches!(
                completion["outcome"].as_str(),
                Some("completed" | "failed" | "interrupted")
            ));
            Ok(Finished {
                id,
                done,
                journal,
                body: completion.to_string(),
                ack: i64::try_from(replay.ack)?,
            })
        }
    }

    pub(crate) fn prune(store: &Store, db: &mut Connection) -> Result<()> {
        // Keep expensive reads outside the write transaction. Look past a
        // few ambiguous files without scanning an entire history each time.
        let ids = db
            .prepare(
                "SELECT a.id FROM attempts a JOIN synced_journals s ON a.id=s.id
                 WHERE a.phase='synced' AND a.rowid <= (SELECT max(rowid) FROM attempts)-?1
                   AND NOT EXISTS (SELECT 1 FROM journal_owners WHERE id=a.id)
                   AND NOT EXISTS (SELECT 1 FROM events WHERE attempt_id=a.id)
                   AND NOT EXISTS (SELECT 1 FROM inputs i WHERE i.attempt_id=a.id
                       AND NOT EXISTS (SELECT 1 FROM journal_inputs j
                           WHERE j.attempt_id=i.attempt_id AND j.message_id=i.message_id AND j.phase=i.phase))
                 ORDER BY a.rowid LIMIT ?2",
            )?
            .query_map([KEEP, i64::try_from(BATCH * 4)?], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            return Ok(());
        }
        let dirs = Directories::open(store)?;
        let candidates: Vec<_> = ids
            .into_iter()
            .filter_map(|id| dirs.inspect(id).ok())
            .take(BATCH)
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }

        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut removed = Vec::new();
        for item in candidates {
            // Preserve imported events and inputs, including shared phases
            // changed by another writer since the journal's last update.
            let changed = tx.execute(
                "DELETE FROM attempts
                 WHERE id=?1 AND phase='synced' AND ack=?2 AND completion=?3
                   AND rowid <= (SELECT max(rowid) FROM attempts)-?4
                   AND EXISTS (SELECT 1 FROM synced_journals WHERE id=?1)
                   AND NOT EXISTS (SELECT 1 FROM journal_owners WHERE id=?1)
                   AND NOT EXISTS (SELECT 1 FROM events WHERE attempt_id=?1)
                   AND NOT EXISTS (SELECT 1 FROM inputs i WHERE i.attempt_id=?1
                       AND NOT EXISTS (SELECT 1 FROM journal_inputs j
                           WHERE j.attempt_id=i.attempt_id AND j.message_id=i.message_id AND j.phase=i.phase))",
                params![item.id, item.ack, item.body, KEEP],
            )?;
            if changed == 1 {
                tx.execute("DELETE FROM inputs WHERE attempt_id=?1", [&item.id])?;
                tx.execute("DELETE FROM journal_inputs WHERE attempt_id=?1", [&item.id])?;
                tx.execute("INSERT INTO pruned_journals(id) VALUES(?1)", [&item.id])?;
                tx.execute("DELETE FROM synced_journals WHERE id=?1", [&item.id])?;
                removed.push(item);
            }
        }
        tx.commit()?;
        // The tombstone now prevents a repeated claim even if the process
        // stops between unlinks. A leftover file is safer than a second run.
        for item in removed {
            if item.journal.remove(&dirs.delivery).is_ok() {
                let _ = item.done.remove(&dirs.done);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{fs, os::unix::fs::symlink};

        #[test]
        fn inspection_releases_the_lock_while_a_duplicate_descriptor_survives() -> Result<()> {
            let temp = tempfile::tempdir()?;
            let dir = File::open(temp.path())?;
            fs::write(temp.path().join("record"), "")?;
            let witness = Witness::open(&dir, "record".into())?;
            let duplicate = witness.file.try_clone()?;
            assert!(Witness::open(&dir, "record".into()).is_err());
            drop(witness);
            let next = Witness::open(&dir, "record".into())?;
            drop(duplicate);
            assert!(Witness::open(&dir, "record".into()).is_err());
            drop(next);
            Witness::open(&dir, "record".into())?;
            Ok(())
        }

        #[test]
        fn inspection_preserves_unacknowledged_torn_and_unknown_records() -> Result<()> {
            let temp = tempfile::tempdir()?;
            let store = Store(temp.path().canonicalize()?.join("runner-state"));
            for part in ["done", "pending", "delivery"] {
                fs::create_dir_all(store.0.join(part))?;
            }
            fs::write(
                store.done("item")?,
                br#"{"outcome":"completed","last_seq":0}"#,
            )?;
            let dirs = Directories::open(&store)?;
            let journal = store.0.join("delivery/item.jsonl");
            for content in [
                "{\"Append\":[{\"seq\":1,\"kind\":\"delta\",\"payload\":{}}]}\n",
                "{\"Append\":",
                "{\"Other\":true}\n",
                "\"Retired\"\n",
            ] {
                fs::write(&journal, content)?;
                assert!(dirs.inspect("item".into()).is_err());
                assert_eq!(fs::read_to_string(&journal)?, content);
            }
            fs::write(&journal, "")?;
            dirs.inspect("item".into())?;
            symlink("missing", store.pending("item")?)?;
            assert!(dirs.inspect("item".into()).is_err());
            let outside = temp.path().join("outside");
            fs::rename(store.0.join("delivery"), &outside)?;
            symlink(outside, store.0.join("delivery"))?;
            assert!(Directories::open(&store).is_err());
            Ok(())
        }
    }
}
