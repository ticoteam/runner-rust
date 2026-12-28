//! A separate, best-effort queue. A diagnostic must never take an event
//! sequence number, prevent a turn from finishing or hold a DB lock over I/O.
use super::{Engine, Hub, Refusal, Store, segment, shared};
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};
use tokio::{task::spawn_blocking, time::timeout};

fn open(store: &Store) -> Result<Connection> {
    let db = shared::open(&store.0)?;
    // Isolate local fixture data from any imported compatibility tables.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fixture_tool_failures (
            revision INTEGER PRIMARY KEY AUTOINCREMENT,
            attempt TEXT NOT NULL, item TEXT NOT NULL, detail TEXT NOT NULL,
            saved INTEGER NOT NULL DEFAULT (unixepoch()), UNIQUE(attempt,item)
        )",
    )?;
    Ok(db)
}

fn save(db: &mut Connection, id: &str, detail: &Value) -> Result<()> {
    let item = detail["item_id"].as_str().context("missing tool id")?;
    let tx = db.transaction()?;
    tx.execute(
        "DELETE FROM fixture_tool_failures WHERE saved < unixepoch('now', '-7 days')",
        [],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO fixture_tool_failures(attempt,item,detail) VALUES(?,?,?)",
        params![segment(id)?, item, detail.to_string()],
    )?;
    tx.execute(
        "DELETE FROM fixture_tool_failures WHERE revision IN (
            SELECT revision FROM fixture_tool_failures WHERE attempt=?
            ORDER BY revision DESC LIMIT -1 OFFSET 20)",
        [id],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) async fn record(store: &Store, id: &str, detail: Value) {
    let store = store.clone();
    let id = id.to_owned();
    let _ = spawn_blocking(move || save(&mut open(&store)?, &id, &detail)).await;
}

struct Batch {
    attempt: String,
    revisions: Vec<i64>,
    details: Vec<Value>,
}

fn pending(db: &Connection, id: Option<&str>) -> Result<Vec<Batch>> {
    let mut query = db.prepare(
        "SELECT attempt,revision,detail FROM fixture_tool_failures
         WHERE (?1 IS NULL OR attempt=?1) AND saved >= unixepoch('now', '-7 days')
         ORDER BY attempt,revision LIMIT 200",
    )?;
    let mut rows = query.query([id])?;
    let mut batches: Vec<Batch> = Vec::new();
    while let Some(row) = rows.next()? {
        let attempt: String = row.get(0)?;
        if batches.last().is_none_or(|b| b.attempt != attempt) {
            if batches.len() == 10 {
                break;
            }
            batches.push(Batch {
                attempt,
                revisions: vec![],
                details: vec![],
            });
        }
        let batch = batches.last_mut().unwrap();
        batch.revisions.push(row.get::<_, i64>(1)?);
        let detail: String = row.get(2)?;
        batch.details.push(serde_json::from_str(&detail)?);
    }
    Ok(batches)
}

fn acknowledge(db: &mut Connection, revisions: &[i64]) -> Result<()> {
    // Replacing a call during an upload allocates a fresh revision. An old
    // response must never clear the new detail, even after a pruning pass.
    let tx = db.transaction()?;
    for revision in revisions {
        tx.execute(
            "DELETE FROM fixture_tool_failures WHERE revision=?",
            [revision],
        )?;
    }
    tx.commit()?;
    Ok(())
}

async fn upload(hub: &Hub, store: &Store, id: Option<&str>) -> Result<()> {
    let root = store.clone();
    let filter = id.map(str::to_owned);
    let batches = spawn_blocking(move || pending(&open(&root)?, filter.as_deref())).await??;
    for batch in batches {
        let path = format!("attempts/{}/diagnostics", segment(&batch.attempt)?);
        let body = json!({"failed_tools":batch.details});
        let key = format!("failed-tools:{}:{:?}", batch.attempt, batch.revisions);
        let retire = match timeout(Duration::from_secs(2), hub.post(&path, &body, &key)).await {
            Ok(Ok(_)) => true,
            Ok(Err(error)) => error
                .downcast_ref::<Refusal>()
                .is_some_and(|r| (400..500).contains(&r.status) && !matches!(r.status, 408 | 429)),
            Err(_) => false,
        };
        if retire {
            let root = store.clone();
            spawn_blocking(move || acknowledge(&mut open(&root)?, &batch.revisions)).await??;
        }
    }
    Ok(())
}

impl Engine {
    pub(crate) async fn upload_failed_tools(&self, id: Option<&str>) {
        if self.run_diagnostics.load(Ordering::Relaxed) {
            let _ = upload(&self.hub, &self.store, id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[test]
    fn pruning_and_old_uploads_cannot_clear_a_replacement() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store(root.path().to_owned());
        let mut db = open(&store)?;
        save(&mut db, "old", &json!({"item_id":"expired"}))?;
        db.execute("UPDATE fixture_tool_failures SET saved=0", [])?;
        assert!(pending(&db, None)?.is_empty());
        for i in 0..22 {
            save(&mut db, "a", &json!({"item_id":i.to_string()}))?;
        }
        let count: i64 = db.query_row("SELECT count(*) FROM fixture_tool_failures", [], |r| {
            r.get(0)
        })?;
        assert_eq!(count, 20);
        let first = pending(&db, Some("a"))?.remove(0);
        assert_eq!(first.details[0]["item_id"], "2");
        assert_eq!(first.details[19]["item_id"], "21");
        save(&mut db, "a", &json!({"item_id":"2","exit_code":8}))?;
        save(&mut db, "b", &json!({"item_id":"2","exit_code":9}))?;
        acknowledge(&mut db, &first.revisions)?;
        let left = pending(&db, None)?;
        assert_eq!(left.len(), 2);
        assert_eq!(left[0].details[0]["exit_code"], 8);
        assert_eq!(left[1].details[0]["exit_code"], 9);
        Ok(())
    }

    #[tokio::test]
    async fn transient_refusals_retry_after_reopening_and_permanent_ones_retire() -> Result<()> {
        let answers = Arc::new(Mutex::new(vec![400_u16, 200, 503, 429, 408]));
        let app = Router::new()
            .route(
                "/api/v2/attempts/a/diagnostics",
                post(|State(replies): State<Arc<Mutex<Vec<u16>>>>, Json(body): Json<Value>| async move {
                    assert_eq!(body["failed_tools"][0]["item_id"], "sample");
                    let code = replies.lock().unwrap().pop().unwrap();
                    (StatusCode::from_u16(code).unwrap(), Json(json!({})))
                }),
            )
            .with_state(answers.clone());
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", socket.local_addr()?))?;
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let root = tempfile::tempdir()?;
        let store = Store(root.path().to_owned());
        record(&store, "a", json!({"item_id":"sample"})).await;
        for _ in 0..3 {
            upload(&hub, &store, Some("a")).await?;
            assert_eq!(pending(&open(&store)?, None)?.len(), 1);
        }
        upload(&hub, &store, None).await?;
        assert!(pending(&open(&store)?, None)?.is_empty());
        record(&store, "a", json!({"item_id":"sample"})).await;
        upload(&hub, &store, None).await?;
        assert!(pending(&open(&store)?, None)?.is_empty());
        assert!(answers.lock().unwrap().is_empty());
        server.abort();
        Ok(())
    }
}
