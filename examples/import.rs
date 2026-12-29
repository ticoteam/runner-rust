//! Time only the synthetic shared SQLite adapter on trusted comparison workers.
use anyhow::{Result, ensure};
use runner_rust::delivery::{Row, compat};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Instant};

fn workload() -> Vec<Row> {
    let mut rows = Vec::new();
    let mut push = |kind: &str, payload: Value| {
        rows.push(Row {
            seq: rows.len() as u64 + 1,
            kind: kind.into(),
            payload,
        });
    };
    push("status", json!({"waiting":""}));
    for n in 0..2000 {
        if n != 0 && n % 400 == 0 {
            for phase in ["started", "completed"] {
                push(
                    "tool",
                    json!({"name":"shell","phase":phase,"item_id":format!("call_{n}")}),
                );
            }
        }
        push(
            "delta",
            json!({"text":format!("Acme renewal line {n:05} is on track. ")}),
        );
    }
    push(
        "message",
        json!({"text":"Acme's renewal summary is ready.","final":true}),
    );
    push("tokens", json!({"input":1200,"output":3400}));
    push("status", json!({"done":true}));
    rows
}

fn fixture(root: &Path, turns: usize, rows: &[Row]) -> Result<u64> {
    let dir = root.join("legacy-fixture");
    fs::create_dir(&dir)?;
    fs::write(dir.join("SYNTHETIC"), compat::MARKER)?;
    let source = dir.join("runner.sqlite");
    let mut db = Connection::open(&source)?;
    db.execute_batch(
        "
        PRAGMA journal_mode=WAL;
        CREATE TABLE attempts (
            id TEXT PRIMARY KEY, payload TEXT NOT NULL, phase TEXT NOT NULL,
            completion TEXT, ack INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX attempts_unfinished ON attempts(1)
            WHERE phase NOT IN ('synced','historical');
        CREATE TABLE events (
            attempt_id TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL,
            payload TEXT NOT NULL, PRIMARY KEY(attempt_id,seq)
        );
    ",
    )?;
    let transaction = db.transaction()?;
    for n in 0..turns {
        transaction.execute(
            "INSERT INTO attempts(id,payload,phase) VALUES(?1,'{}','running')",
            [format!("turn-{n:02}")],
        )?;
    }
    {
        let mut insert =
            transaction.prepare("INSERT INTO events SELECT id,?1,?2,?3 FROM attempts")?;
        for row in rows {
            insert.execute(params![
                i64::try_from(row.seq)?,
                row.kind,
                row.payload.to_string()
            ])?;
        }
    }
    transaction.commit()?;
    drop(db);
    Ok(fs::metadata(source)?.len())
}

fn measure(root: &Path, turns: usize, rows: &[Row]) -> Result<Value> {
    let source_bytes = fixture(root, turns, rows)?;
    let mut timings = [0.0; 2];
    for time in &mut timings {
        let start = Instant::now();
        let pending = compat::import_fixture(root)?;
        *time = start.elapsed().as_secs_f64() * 1000.0;
        ensure!(pending.len() == turns);
        for (n, item) in pending.iter().enumerate() {
            ensure!(item.attempt == format!("turn-{n:02}"));
            ensure!(item.body["last_seq"] == rows.len());
        }
    }
    // Outside both timers, check that each journal contains exactly one import
    // and all expected rows, including original payloads, in sequence.
    let mut journal_bytes = 0;
    for n in 0..turns {
        let bytes = fs::read(root.join(format!("delivery/turn-{n:02}.jsonl")))?;
        journal_bytes += bytes.len();
        let mut record: Value = serde_json::from_slice(&bytes)?;
        let imported: Vec<Row> = serde_json::from_value(record["Import"]["rows"].take())?;
        ensure!(imported == rows, "imported rows changed");
    }
    Ok(json!({
        "turns":turns, "rows_per_turn":rows.len(), "rows":turns * rows.len(),
        "source_bytes":source_bytes, "journal_bytes":journal_bytes,
        "import_ms":timings[0], "reimport_ms":timings[1], "verified":true
    }))
}

fn main() -> Result<()> {
    let rows = workload();
    ensure!(rows.len() == 2012);
    for turns in [1, 10, 30] {
        let dir = tempfile::tempdir()?;
        let result = measure(dir.path(), turns, &rows)?;
        println!("IMPORT_JSON {result}");
    }
    Ok(())
}
