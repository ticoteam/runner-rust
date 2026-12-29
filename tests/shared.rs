//! Exercise the shared outbox at the actual engine and loopback HTTP boundaries.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use runner_rust::{
    delivery::{Delivery, compat},
    state::{self, Config},
    turn::Engine,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

type Trace = Arc<Mutex<Vec<Value>>>;

async fn respond(
    State(trace): State<Trace>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let key = headers.get("idempotency-key").and_then(|v| v.to_str().ok());
    trace.lock().unwrap().push(json!([path, key, body]));
    match path.as_str() {
        "attempts/saved/events" => (StatusCode::OK, Json(json!({"ack_seq":3}))),
        "attempts/stale/complete" => (
            StatusCode::CONFLICT,
            Json(json!({"error":{"code":"stale_lease"}})),
        ),
        "attempts/saved/complete" => (StatusCode::OK, Json(json!({"accepted":true}))),
        _ => (StatusCode::BAD_REQUEST, Json(json!({}))),
    }
}

#[tokio::test]
async fn pinned_shared_schema_recovers_past_stale_completion_only_once() -> Result<()> {
    let Some(root) = std::env::var_os("REFERENCE") else {
        ensure!(std::env::var_os("CI").is_none(), "missing reference");
        return Ok(());
    };
    // Only read the pinned schema literal. Never import or run reference Python.
    let source = fs::read_to_string(PathBuf::from(root).join("runner_support/state.py"))?;
    let (schema, _) = source
        .split_once("c.executescript(\"\"\"")
        .and_then(|(_, s)| s.split_once("\"\"\")"))
        .context("missing pinned SQLite initialization script")?;

    let tmp = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let config_path = tmp.path().join("runner.json");
    let url = format!("http://{}", listener.local_addr()?);
    state::write(&config_path, &json!({"synthetic":true,"url":url}))?;
    let config = Config::open(&config_path)?;
    let store = config.store()?;
    Delivery::default().retire(&store.0, "prior")?;
    let fixture = store.0.join("legacy-fixture");
    fs::create_dir(&fixture)?;
    fs::write(fixture.join("SYNTHETIC"), compat::MARKER)?;
    let path = fixture.join("runner.sqlite");
    let db = Connection::open(&path)?;
    db.execute_batch(schema)?;
    // Completion order follows insertion order, deliberately different from ID order.
    db.execute_batch(r#"
        INSERT INTO attempts(id,payload,phase,completion,ack) VALUES
            ('stale','{}','running',NULL,1),
            ('prior','{}','running',NULL,0),
            ('closed','{}','historical',NULL,0),
            ('sent','{}','synced',NULL,0),
            ('saved','{}','uploading','{"outcome":"completed","text":"done","last_seq":3,"session":"demo"}',1);
        INSERT INTO events VALUES
            ('stale',1,'status','{}'),
            ('prior',1,'status','{}'),
            ('closed',1,'status','{}'),
            ('sent',1,'status','{}'),
            ('saved',1,'status','{}'),
            ('saved',3,'tokens','{"output":8}'),
            ('saved',2,'delta','{"text":"hello"}');
        INSERT INTO import_cursors VALUES ('sample','42');
    "#)?;
    drop(db);
    let before = fs::read(&path)?;

    let trace = Trace::default();
    let router = Router::new()
        .route("/api/v2/{*path}", post(respond))
        .with_state(trace.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let expected = vec![
        json!(["attempts/saved/events", "events:saved:2:3", {"events":[
            {"seq":2,"kind":"delta","payload":{"text":"hello"}},
            {"seq":3,"kind":"tokens","payload":{"output":8}}
        ]}]),
        json!(["attempts/stale/complete", "complete:stale", {
            "outcome":"interrupted","text":"Runner restarted during execution","last_seq":1
        }]),
        json!(["attempts/saved/complete", "complete:saved", {
            "outcome":"completed","text":"done","last_seq":3,"session":"demo"
        }]),
    ];
    for _ in 0..3 {
        let engine = Engine::new(&config)?;
        tokio::time::timeout(Duration::from_secs(10), engine.recover()).await??;
        assert_eq!(*trace.lock().unwrap(), expected);
        assert!(!store.0.join("delivery/prior.jsonl").try_exists()?);
        assert!(compat::import_fixture(&engine.store.0)?.is_empty());
        assert!(compat::complete(&engine.store.0, "stale").is_err());
        ensure!(fs::read(&path)? == before, "source database changed");
    }
    server.abort();
    Ok(())
}
