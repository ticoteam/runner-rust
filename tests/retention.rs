//! Simulate a stop between persisting each accepted completion and updating
//! its SQLite projection. Recovery should need no further HTTP requests.
#![cfg(unix)]

use anyhow::Result;
use runner_rust::{
    state::{self, Config, Store},
    turn::{Control, Engine},
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{
    fs, io::ErrorKind, net::TcpListener, os::unix::fs::symlink, path::PathBuf, sync::Arc,
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::{Notify, watch};

const ACKED: &str = concat!(
    "{\"Append\":[{\"seq\":1,\"kind\":\"delta\",\"payload\":{\"text\":\"ok\"}}]}\n",
    "{\"Sending\":{\"last\":1,\"legacy\":false}}\n",
    "{\"Ack\":1}\n",
);

struct Fixture {
    db: Connection,
    config: Config,
    store: Store,
    listener: TcpListener,
    temp: TempDir,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let path = temp.path().join("config.json");
        let url = format!("http://{}", listener.local_addr()?);
        state::write(&path, &json!({"synthetic":true, "url":url}))?;
        let config = Config::open(&path)?;
        let store = config.store()?;
        Engine::new(&config)?.recover().await?;
        fs::create_dir_all(store.0.join("delivery"))?;
        let db = Connection::open(store.0.join("runner.sqlite"))?;
        Ok(Self {
            db,
            config,
            store,
            listener,
            temp,
        })
    }

    async fn recover(&self) -> Result<()> {
        let engine = Engine::new(&self.config)?;
        let result = tokio::time::timeout(Duration::from_secs(5), engine.recover()).await?;
        assert_eq!(
            self.listener.accept().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        result
    }

    fn journal(&self, id: &str) -> PathBuf {
        self.store.0.join("delivery").join(format!("{id}.jsonl"))
    }

    fn accepted(&self, id: &str, bytes: usize) -> Result<()> {
        self.db.execute(
            "INSERT INTO attempts(id,payload,phase) VALUES(?1,?2,'running')",
            params![id, json!({"id":id,"bot":"test","lane":"main"}).to_string()],
        )?;
        self.db
            .execute("INSERT INTO journal_owners VALUES(?1)", [id])?;
        fs::write(self.journal(id), ACKED)?;
        state::write(
            &self.store.done(id)?,
            &json!({"outcome":"completed","last_seq":1,"text":"a".repeat(bytes)}),
        )
    }

    // These newer attempts occupy rowids without becoming cleanup candidates.
    fn newer(&self, n: i64) -> Result<()> {
        self.db.execute(
            "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<?1)
             INSERT INTO attempts(id,payload,phase) SELECT 'recent-' || i,'{}','claimed' FROM ids",
            [n],
        )?;
        Ok(())
    }

    fn check(&self, id: &str, pruned: bool) -> Result<()> {
        let present: (bool, bool, bool) = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE id=?1),
                    EXISTS(SELECT 1 FROM synced_journals WHERE id=?1),
                    EXISTS(SELECT 1 FROM pruned_journals WHERE id=?1)",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(present, (!pruned, !pruned, pruned), "{id}");
        assert_eq!(self.store.done(id)?.try_exists()?, !pruned, "{id}");
        assert_eq!(self.journal(id).try_exists()?, !pruned, "{id}");
        Ok(())
    }
}

#[tokio::test]
async fn prune_only_follows_owned_input_phases() -> Result<()> {
    let f = Fixture::new().await?;
    for id in ["owned", "changed", "mixed"] {
        f.accepted(id, 0)?;
        f.db.execute("INSERT INTO inputs VALUES(?1,'m','applied')", [id])?;
        f.db.execute("INSERT INTO journal_inputs VALUES(?1,'m','applied')", [id])?;
    }
    f.recover().await?;
    f.db.execute_batch(
        "UPDATE inputs SET phase='pending' WHERE attempt_id='changed';
         INSERT INTO inputs VALUES('mixed','other','pending');",
    )?;
    f.newer(200)?;
    f.accepted("trigger", 0)?;
    f.recover().await?;
    f.check("owned", true)?;
    f.check("changed", false)?;
    f.check("mixed", false)?;
    let rows: (i64, i64, i64) = f.db.query_row(
        "SELECT (SELECT count(*) FROM inputs),
                (SELECT count(*) FROM journal_inputs),
                (SELECT count(*) FROM inputs WHERE phase='pending')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    assert_eq!(rows, (3, 2, 2));
    Ok(())
}

#[tokio::test]
async fn sync_removes_three_old_runs_at_a_time_and_restart_reclaims_space() -> Result<()> {
    let f = Fixture::new().await?;
    for id in ["z", "y", "x", "w", "v", "u"] {
        f.accepted(id, 200_000)?;
    }
    f.recover().await?;
    f.newer(198)?;
    f.accepted("trigger-1", 0)?;
    f.recover().await?;
    for id in ["z", "y", "x"] {
        f.check(id, true)?;
    }
    for id in ["w", "v", "u", "trigger-1"] {
        f.check(id, false)?;
    }
    f.accepted("trigger-2", 0)?;
    f.recover().await?;
    for id in ["w", "v", "u"] {
        f.check(id, true)?;
    }
    f.check("trigger-1", false)?;
    f.check("trigger-2", false)?;
    let pages = || {
        f.db.pragma_query_value(None, "page_count", |row| row.get::<_, i64>(0))
    };
    let before = pages()?;
    f.recover().await?;
    assert!(pages()? * 2 < before);
    let left: i64 =
        f.db.query_row("SELECT count(*) FROM attempts", [], |row| row.get(0))?;
    assert_eq!(left, 200);

    let engine = Engine::new(&f.config)?;
    let (control, _) = watch::channel(Control::Run);
    tokio::time::timeout(
        Duration::from_secs(2),
        engine.run(json!({"id":"z"}), control, Arc::new(Notify::new()), false),
    )
    .await??;
    f.check("z", true)?;
    assert!(!f.store.pending("z")?.try_exists()?);
    assert_eq!(
        f.listener.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    Ok(())
}

#[tokio::test]
async fn unowned_lost_imported_and_conflicting_evidence_survives() -> Result<()> {
    let f = Fixture::new().await?;
    let ids = [
        "foreign",
        "lost",
        "running",
        "historical",
        "import",
        "mismatch",
        "events",
        "inputs",
    ];
    for id in ids {
        f.accepted(id, 0)?;
    }
    f.recover().await?;
    f.db.execute_batch(
        "DELETE FROM synced_journals WHERE id='foreign';
         UPDATE attempts SET phase='running' WHERE id='running';
         UPDATE attempts SET phase='historical' WHERE id='historical';
         UPDATE attempts SET ack=0 WHERE id='mismatch';
         INSERT INTO events VALUES('events',2,'delta','{}');
         INSERT INTO inputs VALUES('inputs','m1','pending');",
    )?;
    fs::write(f.store.0.join("delivery/lost.lost"), "")?;
    let imported = "{\"Import\":{\"ack\":1,\"fingerprint\":\"fixture\",\"rows\":[]}}\n";
    fs::write(f.journal("import"), imported)?;
    f.newer(199)?;
    f.accepted("trigger", 0)?;
    f.recover().await?;
    for id in ids {
        let rows: i64 =
            f.db.query_row("SELECT count(*) FROM attempts WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        assert_eq!(rows, 1, "{id}");
        assert!(f.store.done(id)?.is_file());
        assert_eq!(
            fs::read_to_string(f.journal(id))?,
            if id == "import" { imported } else { ACKED }
        );
    }
    f.check("trigger", false)?;
    Ok(())
}

#[tokio::test]
async fn linked_files_and_locked_journals_stay_in_place() -> Result<()> {
    let f = Fixture::new().await?;
    for id in ["symlink", "hard", "locked", "eligible"] {
        f.accepted(id, 0)?;
    }
    f.recover().await?;
    let outside = f.temp.path().join("outside");
    let done = f.store.done("symlink")?;
    fs::rename(&done, &outside)?;
    symlink(&outside, &done)?;
    fs::hard_link(f.journal("hard"), f.temp.path().join("second"))?;
    let lock = fs::File::open(f.journal("locked"))?;
    lock.try_lock()?;
    f.newer(199)?;
    f.accepted("trigger", 0)?;
    // The ordinary uploader runs after settlement and reports the busy log.
    let error = f.recover().await.unwrap_err();
    assert!(error.to_string().contains("delivery log unavailable"));
    f.check("eligible", true)?;
    for id in ["symlink", "hard", "locked"] {
        f.check(id, false)?;
    }
    assert!(done.is_symlink());
    assert!(outside.is_file());
    assert_eq!(fs::read_to_string(f.temp.path().join("second"))?, ACKED);
    drop(lock);
    Ok(())
}

#[tokio::test]
async fn rowid_boundary_and_failed_tombstone_insert_keep_the_original_files() -> Result<()> {
    let f = Fixture::new().await?;
    f.accepted("old", 0)?;
    f.recover().await?;
    f.newer(198)?;
    f.accepted("row-200", 0)?;
    f.recover().await?;
    f.check("old", false)?;
    f.db.execute_batch(
        "CREATE TRIGGER reject_tombstone BEFORE INSERT ON pruned_journals
         BEGIN SELECT RAISE(ABORT, 'synthetic interruption'); END;",
    )?;
    f.accepted("row-201", 0)?;
    f.recover().await?;
    f.check("old", false)?;
    f.check("row-201", false)?;
    assert_eq!(fs::read_to_string(f.journal("old"))?, ACKED);
    f.db.execute_batch("DROP TRIGGER reject_tombstone")?;
    f.accepted("row-202", 0)?;
    f.recover().await?;
    f.check("old", true)?;
    Ok(())
}
