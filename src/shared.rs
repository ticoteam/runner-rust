//! The updater observes active turns through runner.sqlite. The journal owns
//! event durability. An ownership table separates local rows from imported data.
use crate::{
    delivery::journal,
    hub::segment,
    state::{self, Store},
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

pub(crate) fn checked_path(root: &Path) -> Result<std::path::PathBuf> {
    let root = state::temporary(root)?;
    let path = root.join("runner.sqlite");
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let candidate = root.join(format!("runner.sqlite{suffix}"));
        {
            let metadata = match fs::symlink_metadata(candidate) {
                Ok(info) => info,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            ensure!(metadata.is_file(), "unexpected shared state");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // A retiring SQLite sidecar can report zero links to a
                // concurrent stat. Reject additional names for the same inode.
                if metadata.nlink() == 0 && !suffix.is_empty() {
                    continue;
                }
                ensure!(metadata.nlink() == 1, "linked state file");
            }
        }
    }
    Ok(path)
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS attempts (
        id TEXT PRIMARY KEY, payload TEXT NOT NULL, phase TEXT NOT NULL,
        completion TEXT, ack INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS attempts_unfinished ON attempts(1)
        WHERE phase NOT IN ('synced','historical');
    CREATE TABLE IF NOT EXISTS events (
        attempt_id TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL,
        payload TEXT NOT NULL, PRIMARY KEY(attempt_id,seq)
    );
    CREATE TABLE IF NOT EXISTS sessions (
        bot TEXT NOT NULL, conversation TEXT NOT NULL, runtime TEXT NOT NULL,
        thread TEXT NOT NULL, PRIMARY KEY(bot,conversation,runtime)
    );
    CREATE TABLE IF NOT EXISTS inputs (
        attempt_id TEXT NOT NULL, message_id TEXT NOT NULL, phase TEXT NOT NULL,
        PRIMARY KEY(attempt_id,message_id)
    );
    CREATE TABLE IF NOT EXISTS session_epochs (
        bot TEXT NOT NULL, conversation_id TEXT NOT NULL, session TEXT NOT NULL,
        epoch INTEGER NOT NULL, PRIMARY KEY(bot,conversation_id,session)
    );
    CREATE TABLE IF NOT EXISTS session_cursors (thread TEXT PRIMARY KEY, message TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS session_repo_rules (thread TEXT PRIMARY KEY, digest TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS import_cursors (source TEXT PRIMARY KEY,cursor TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS imports (
        source TEXT NOT NULL,external_id TEXT NOT NULL,phase TEXT NOT NULL,meeting_id TEXT,
        PRIMARY KEY(source,external_id)
    );
    CREATE TABLE IF NOT EXISTS left_out_reported (
        bot TEXT NOT NULL, path TEXT NOT NULL, stamp TEXT NOT NULL, PRIMARY KEY(bot,path)
    );
    CREATE TABLE IF NOT EXISTS close_transcript_pending (
        resource_type TEXT NOT NULL, external_id TEXT NOT NULL,
        created TEXT NOT NULL, last_checked TEXT NOT NULL, PRIMARY KEY(resource_type,external_id)
    );
    CREATE TABLE IF NOT EXISTS journal_owners (id TEXT PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS journal_inputs (
        attempt_id TEXT NOT NULL, message_id TEXT NOT NULL, phase TEXT NOT NULL,
        PRIMARY KEY(attempt_id,message_id)
    );
    CREATE TABLE IF NOT EXISTS synced_journals (id TEXT PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS pruned_journals (id TEXT PRIMARY KEY);
";

/// Every object that SCHEMA creates.
const OBJECTS: [&str; 16] = [
    "attempts",
    "attempts_unfinished",
    "events",
    "sessions",
    "inputs",
    "session_epochs",
    "session_cursors",
    "session_repo_rules",
    "import_cursors",
    "imports",
    "left_out_reported",
    "close_transcript_pending",
    "journal_owners",
    "journal_inputs",
    "synced_journals",
    "pruned_journals",
];

/// Creation commits everything at once, so a reader finds the whole schema or
/// none of it. Look on every open, because the file can be replaced or come
/// from another writer of the shared format.
fn initialized(db: &Connection) -> Result<bool> {
    let mut query = db.prepare("SELECT name FROM sqlite_schema WHERE type IN ('table','index')")?;
    let mut rows = query.query([])?;
    let mut found = 0;
    while let Some(row) = rows.next()? {
        found += usize::from(OBJECTS.contains(&row.get_ref(0)?.as_str()?));
    }
    Ok(found == OBJECTS.len())
}

pub(crate) fn open(root: &Path) -> Result<Connection> {
    let path = checked_path(root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
    }
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(10))?;
    // Keep SQLite's rollback journal for fresh macOS databases. The system
    // read-only client must be able to open the file after the last writer
    // closes and removes its WAL sidecars. Leave existing journal modes intact.
    #[cfg(not(target_os = "macos"))]
    db.execute_batch("PRAGMA journal_mode=WAL;")?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL;")?;
    if !initialized(&db)? {
        // Another opener may have created it since. This waits for that
        // transaction, and every statement accepts its result.
        db.execute_batch(&format!("BEGIN IMMEDIATE; {SCHEMA} COMMIT;"))?;
    }
    Ok(db)
}

fn marker(store: &Store, id: &str) -> Result<()> {
    let file = store.pending(id)?;
    if !file.try_exists()? {
        state::write(
            &file,
            &json!({"outcome":"interrupted","text":"","error":"runner restarted during turn"}),
        )?;
    }
    Ok(())
}

/// Publish the claim before passing it to an asynchronous worker. The window
/// before the pending file is durable is covered by restore().
pub(crate) fn claim(store: &Store, id: &str, attempt: &Value) -> Result<()> {
    segment(id)?;
    let mut db = open(&store.0)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Only synthetic routing fields are needed by this projection.
    let mut payload = json!({"id":id,"bot":attempt["bot"],"lane":attempt["lane"]});
    if let Some(repository) = attempt["burst_repository"].as_str() {
        payload["burst_repository"] = json!(repository);
    }
    let added = tx.execute(
        "INSERT OR IGNORE INTO attempts(id,payload,phase) VALUES(?1,?2,'claimed')",
        params![id, payload.to_string()],
    )?;
    if added == 1 {
        tx.execute("INSERT INTO journal_owners VALUES(?1)", [id])?;
    } else {
        ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM journal_owners WHERE id=?1)",
                [id],
                |r| r.get::<_, bool>(0)
            )?,
            "unexpected attempt collision"
        );
    }
    tx.commit()?;
    marker(store, id)
}

pub(crate) fn finished(store: &Store, id: &str) -> Result<bool> {
    if store.done(id)?.try_exists()? {
        return Ok(true);
    }
    Ok(open(&store.0)?.query_row(
        "SELECT EXISTS(SELECT 1 FROM pruned_journals WHERE id=?1)",
        [id],
        |row| row.get(0),
    )?)
}

// Persist the provider's acceptance separately from observation of the
// actual message. A delayed RPC response cannot undo a recorded read.
pub(crate) fn input_phase(store: &Store, id: &str, mid: &str, phase: &str) -> Result<()> {
    let mut db = open(&store.0)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM journal_owners WHERE id=?1)",
            [id],
            |row| row.get::<_, bool>(0)
        )?,
        "input has no local owner"
    );
    let previous = |sql| {
        tx.query_row(sql, [id, mid], |row| row.get::<_, String>(0))
            .optional()
    };
    let public = previous("SELECT phase FROM inputs WHERE attempt_id=?1 AND message_id=?2")?;
    let local = previous("SELECT phase FROM journal_inputs WHERE attempt_id=?1 AND message_id=?2")?;
    ensure!(public == local, "unexpected input collision");
    if local.as_deref() == Some("applied") || local.as_deref() == Some(phase) {
        return Ok(());
    }
    for sql in [
        "INSERT INTO inputs(attempt_id,message_id,phase) VALUES(?1,?2,?3)
         ON CONFLICT(attempt_id,message_id) DO UPDATE SET phase=excluded.phase",
        "INSERT INTO journal_inputs(attempt_id,message_id,phase) VALUES(?1,?2,?3)
         ON CONFLICT(attempt_id,message_id) DO UPDATE SET phase=excluded.phase",
    ] {
        tx.execute(sql, params![id, mid, phase])?;
    }
    tx.commit()?;
    Ok(())
}

/// A saved completion already owns its wire body. Only reconstruct the
/// follow-ups that were still awaiting a read when execution stopped.
pub(crate) fn unread(store: &Store, id: &str) -> Result<Vec<String>> {
    let db = open(&store.0)?;
    let mut query = db.prepare(
        "SELECT j.message_id FROM journal_inputs j
         JOIN inputs i USING(attempt_id,message_id,phase)
         JOIN journal_owners o ON o.id=j.attempt_id
         WHERE j.attempt_id=?1 AND j.phase IN ('steered','carried') ORDER BY j.rowid",
    )?;
    Ok(query
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn running(store: &Store, id: &str) -> Result<()> {
    let updated = open(&store.0)?.execute(
        "UPDATE attempts SET phase='running'
        WHERE id=?1 AND phase IN ('claimed','running') AND id IN (SELECT id FROM journal_owners)",
        [id],
    )?;
    ensure!(updated == 1, "attempt has no active claim");
    Ok(())
}

fn settle(store: &Store, id: &str) -> Result<()> {
    let lost = store
        .0
        .join("delivery")
        .join(format!("{id}.lost"))
        .try_exists()?;
    let refused = store
        .0
        .join("delivery")
        .join(format!("{id}.refused"))
        .try_exists()?;
    let phase = if lost || refused {
        "historical"
    } else {
        "synced"
    };
    let body: Value = state::read(&store.done(id)?)?;
    // A synced attempt was drained through its last sequence. One without a
    // lease can stop before that, and only its journal knows how far it got.
    let ack = if lost || refused {
        i64::try_from(journal::acknowledged(&store.0, id)?)?
    } else {
        body["last_seq"].as_i64().unwrap_or_default()
    };
    let mut db = open(&store.0)?;
    let tx = db.transaction()?;
    let owned = tx.execute("DELETE FROM journal_owners WHERE id=?1", [id])? == 1;
    if owned {
        tx.execute(
            "UPDATE attempts SET phase=?2, completion=?3, ack=?4 WHERE id=?1",
            params![id, phase, (refused || !lost).then(|| body.to_string()), ack],
        )?;
        if !lost && !refused {
            tx.execute("INSERT INTO synced_journals VALUES(?1)", [id])?;
        }
    }
    tx.commit()?;
    if owned && !lost && !refused && crate::retention::prune(store, &mut db).is_err() {
        store.flight("runner.cleanup", json!({"ok":false,"phase":"prune"}))?;
    }
    Ok(())
}

pub(crate) fn finish(store: &Store, id: &str) -> Result<()> {
    store.finish(id)?;
    settle(store, id)
}

pub(crate) fn restore(store: &Store) -> Result<()> {
    let db = open(&store.0)?;
    if crate::retention::shrink(&db).is_err() {
        store.flight("runner.cleanup", json!({"ok":false,"phase":"vacuum"}))?;
    }
    let mut query = db.prepare("SELECT id FROM journal_owners ORDER BY rowid")?;
    let ids = query
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(query);
    drop(db);
    for id in ids {
        if store.done(&id)?.try_exists()? {
            settle(store, &id)?;
        } else {
            marker(store, &id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::{
        Row,
        journal::{Entry, Flight},
    };
    use std::{collections::HashSet, time::Instant};

    fn count(store: &Store) -> Result<i64> {
        Ok(open(&store.0)?.query_row(
            "SELECT count(*) FROM attempts WHERE phase IN ('claimed','running')",
            [],
            |row| row.get(0),
        )?)
    }

    #[test]
    fn observe_projected_lifecycle() -> Result<()> {
        for turns in [1, 10, 30] {
            let temp = tempfile::tempdir()?;
            let store = Store(temp.path().to_owned());
            for name in ["pending", "done"] {
                fs::create_dir(store.0.join(name))?;
            }
            let names: Vec<_> = (0..turns).map(|n| format!("turn-{n}")).collect();
            let started = Instant::now();
            for id in &names {
                claim(&store, id, &json!({"id":id,"bot":"demo","lane":id}))?;
                running(&store, id)?;
            }
            let start_ms = started.elapsed().as_secs_f64() * 1000.;
            assert_eq!(count(&store)?, turns);
            let ending = Instant::now();
            for id in &names {
                state::write(
                    &store.pending(id)?,
                    &json!({"outcome":"completed","last_seq":0}),
                )?;
                finish(&store, id)?;
            }
            let end_ms = ending.elapsed().as_secs_f64() * 1000.;
            assert_eq!(count(&store)?, 0);
            println!(
                "PROJECTION_JSON {}",
                json!({"turns":turns,"claim_and_start_ms":start_ms,
                "completion_ms":end_ms,"verified":true})
            );
        }
        Ok(())
    }

    #[test]
    fn an_initialized_database_opens_without_the_write_lock() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let first = open(temp.path())?;
        let created = first
            .prepare("SELECT name FROM sqlite_schema WHERE sql IS NOT NULL")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<HashSet<String>>>()?;
        assert_eq!(created, HashSet::from(OBJECTS.map(String::from)));
        let changes = || first.pragma_query_value(None, "schema_version", |r| r.get::<_, i64>(0));
        let before = changes()?;
        let peer = Connection::open(temp.path().join("runner.sqlite"))?;
        peer.execute_batch("BEGIN IMMEDIATE")?;
        // The writer never yields, so needing its lock would be an error.
        let second = open(temp.path())?;
        let rows: i64 = second.query_row("SELECT count(*) FROM attempts", [], |r| r.get(0))?;
        assert_eq!(rows, 0);
        peer.execute_batch("ROLLBACK")?;
        assert_eq!(changes()?, before);

        // A file from an older or different writer is completed in place.
        second.execute(
            "INSERT INTO attempts(id,payload,phase) VALUES('kept','{}','synced')",
            [],
        )?;
        for missing in ["TABLE pruned_journals", "INDEX attempts_unfinished"] {
            second.execute_batch(&format!("DROP {missing}"))?;
            assert!(!initialized(&second)?, "{missing}");
            assert!(initialized(&open(temp.path())?)?, "{missing}");
        }
        let kept: String = second.query_row("SELECT id FROM attempts", [], |r| r.get(0))?;
        assert_eq!(kept, "kept");
        Ok(())
    }

    #[test]
    fn concurrent_openers_agree_on_one_schema() -> Result<()> {
        for _ in 0..10 {
            let temp = tempfile::tempdir()?;
            // Settle the journal mode first. SQLite does not wait for the busy
            // timeout when several connections convert the same new file.
            let empty = Connection::open(temp.path().join("runner.sqlite"))?;
            #[cfg(not(target_os = "macos"))]
            empty.execute_batch("PRAGMA journal_mode=WAL;")?;
            assert!(!initialized(&empty)?);
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                let openers: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            initialized(&open(temp.path())?)
                        })
                    })
                    .collect();
                for opener in openers {
                    assert!(opener.join().unwrap()?);
                }
                anyhow::Ok(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn a_historical_attempt_keeps_only_the_acknowledged_cursor() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        for name in ["pending", "done", "delivery"] {
            fs::create_dir(store.0.join(name))?;
        }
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
        // The last range was sent, but its answer was a lost lease.
        let mut log = String::new();
        for entry in [
            Entry::Append((1..=5).map(row).collect()),
            sending(2),
            Entry::Ack(2),
            sending(5),
            Entry::Retired,
        ] {
            log += &serde_json::to_string(&entry)?;
            log.push('\n');
        }
        // A publisher stopped while writing its next record.
        log += r#"{"Append":["#;
        for (id, fence, log, expected) in [
            ("lost", "lost", Some(&log), 2),
            ("refused", "refused", Some(&log), 2),
            ("unstarted", "lost", None, 0),
        ] {
            claim(&store, id, &json!({}))?;
            let path = store.0.join(format!("delivery/{id}.jsonl"));
            if let Some(log) = log {
                fs::write(&path, log)?;
            }
            fs::write(store.0.join(format!("delivery/{id}.{fence}")), "")?;
            state::write(
                &store.pending(id)?,
                &json!({"outcome":"completed","last_seq":5}),
            )?;
            finish(&store, id)?;
            let saved: (String, i64) = open(&store.0)?.query_row(
                "SELECT phase,ack FROM attempts WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(saved, ("historical".into(), expected), "{id}");
            // Settlement reads the evidence without repairing or creating it.
            assert_eq!(fs::read_to_string(path).ok().as_ref(), log, "{id}");
        }
        Ok(())
    }

    #[test]
    fn applied_inputs_are_final_and_foreign_rows_are_preserved() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        fs::create_dir(store.0.join("pending"))?;
        claim(&store, "a", &json!({}))?;
        input_phase(&store, "a", "m", "dispatching")?;
        input_phase(&store, "a", "m", "applied")?;
        input_phase(&store, "a", "m", "steered")?;
        let db = open(&store.0)?;
        assert_eq!(
            db.query_row("SELECT phase FROM inputs", [], |row| row
                .get::<_, String>(0))?,
            "applied"
        );
        db.execute("INSERT INTO inputs VALUES('a','m2','steered')", [])?;
        assert!(input_phase(&store, "a", "m2", "applied").is_err());
        assert!(unread(&store, "a")?.is_empty());
        db.execute("UPDATE inputs SET phase='pending' WHERE message_id='m'", [])?;
        assert!(input_phase(&store, "a", "m", "carried").is_err());
        Ok(())
    }

    #[test]
    fn interruptions_on_either_side_of_the_pending_file_are_repaired() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        for name in ["pending", "done"] {
            fs::create_dir(store.0.join(name))?;
        }
        claim(&store, "before", &json!({}))?;
        fs::remove_file(store.pending("before")?)?;
        claim(&store, "after", &json!({}))?;
        store.finish("after")?;
        assert_eq!(count(&store)?, 2);
        restore(&store)?;
        assert_eq!(count(&store)?, 1);
        assert!(store.pending("before")?.exists());
        assert!(!store.pending("after")?.exists());
        Ok(())
    }
}
