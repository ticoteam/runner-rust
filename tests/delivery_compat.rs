use anyhow::Result;
use runner_rust::delivery::{Delivery, Receipt, compat};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

fn fixture(root: &Path) -> Result<Connection> {
    let dir = root.join("legacy-fixture");
    fs::create_dir(&dir)?;
    fs::write(dir.join("SYNTHETIC"), compat::MARKER)?;
    let conn = Connection::open(dir.join("runner.sqlite"))?;
    conn.execute_batch("
        PRAGMA journal_mode=WAL;
        CREATE TABLE attempts (
            id TEXT PRIMARY KEY, payload TEXT NOT NULL, phase TEXT NOT NULL,
            completion TEXT, ack INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE events (
            attempt_id TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL,
            payload TEXT NOT NULL, PRIMARY KEY(attempt_id,seq)
        );
        INSERT INTO attempts VALUES
            ('running','{}','running',NULL,1),
            ('sent','{}','synced',NULL,0),
            ('closed','{}','historical',NULL,0),
            ('new','{}','claimed',NULL,0),
            ('saved','{}','uploading','{\"outcome\":\"completed\",\"text\":\"ok\",\"last_seq\":1}',0);
        INSERT INTO events VALUES
            ('running',1,'status','{}'),
            ('running',3,'tokens','{\"count\":2}'),
            ('running',2,'delta','{\"text\":\"synthetic\"}'),
            ('saved',1,'message','{\"text\":\"ok\"}'),
            ('sent',1,'status','{}'),
            ('closed',1,'status','{}');
    ")?;
    Ok(conn)
}

#[tokio::test]
async fn shared_sqlite_pending_suffix_then_completion_with_repeated_restart() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let db = fixture(root)?;
    let imported = compat::import_fixture(root)?;
    let ids: Vec<_> = imported.iter().map(|r| r.attempt.as_str()).collect();
    assert_eq!(ids, ["running", "new", "saved"]);
    assert_eq!(
        imported[0].body,
        json!({
            "outcome":"interrupted", "text":"Runner restarted during execution", "last_seq":3
        })
    );
    assert_eq!(imported[1].body["last_seq"], 0);
    assert_eq!(imported[2].body["text"], "ok");
    assert_eq!(imported[2].body["outcome"], "completed");
    assert_eq!(imported[2].key, "complete:saved");
    assert!(compat::complete(root, "running").is_err());
    assert_eq!(compat::import_fixture(root)?.len(), 3);
    let keys = Arc::new(Mutex::new(Vec::new()));
    let seen = keys.clone();
    Delivery::default()
        .recover(root, move |upload| {
            seen.lock().unwrap().push(upload.key);
            if upload.attempt == "running" {
                assert_eq!(upload.events[0].seq, 2);
                assert_eq!(upload.events[0].payload["text"], "synthetic");
                assert_eq!(upload.events[1].kind, "tokens");
            }
            std::future::ready(Ok(Receipt::Ack(upload.events.last().unwrap().seq)))
        })
        .await?;
    assert_eq!(
        *keys.lock().unwrap(),
        ["events:running:2:3", "events:saved:1:1"]
    );
    assert_eq!(compat::import_fixture(root)?.len(), 3);
    Delivery::default()
        .recover(root, |_| async { panic!("unexpected replay") })
        .await?;
    for completion in imported {
        compat::complete(root, &completion.attempt)?;
    }
    assert!(compat::import_fixture(root)?.is_empty());
    let count: i32 = db.query_row(
        "SELECT count(*) FROM attempts WHERE phase='synced'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn no_discovery_no_native_overwrite_and_no_gap_repair() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    assert!(compat::import_fixture(root)?.is_empty());
    let db = fixture(root)?;
    let marker = root.join("legacy-fixture/SYNTHETIC");
    fs::remove_file(&marker)?;
    assert!(compat::import_fixture(root)?.is_empty());
    fs::write(&marker, "wrong")?;
    assert!(compat::import_fixture(root).is_err());
    fs::write(&marker, compat::MARKER)?;
    db.execute(
        "DELETE FROM events WHERE attempt_id='running' AND seq=2",
        [],
    )?;
    assert!(compat::import_fixture(root).is_err());
    assert!(!root.join("delivery").exists());
    db.execute(
        "DELETE FROM events WHERE attempt_id='running' AND seq=3",
        [],
    )?;
    compat::import_fixture(root)?;
    db.execute("UPDATE attempts SET ack=0 WHERE id='running'", [])?;
    assert!(compat::import_fixture(root).is_err());
    Ok(())
}
