//! A marked synthetic snapshot and native journal share a supervisor, never a receipt.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::{
    delivery::{Delivery, compat},
    hub::Refusal,
    jobs::SideState,
    state::{self, Config, Store},
    supervisor,
    turn::Engine,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path as Directory,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::Notify, time::timeout};

#[derive(Debug, PartialEq, Eq)]
struct Post {
    path: String,
    key: String,
    bytes: Bytes,
    beats: usize,
}

#[derive(Default)]
struct Trace {
    posts: Vec<Post>,
    beats: usize,
    claims: usize,
}

#[derive(Default)]
struct Hub {
    trace: Mutex<Trace>,
    offered: Notify,
}

async fn respond(
    State(hub): State<Arc<Hub>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> (StatusCode, Json<Value>) {
    let mut trace = hub.trace.lock().unwrap();
    let ok = |body| (StatusCode::OK, Json(body));
    match path.as_str() {
        "runners/heartbeat" => {
            trace.beats += 1;
            return ok(json!({"turns_at_once":1}));
        }
        "jobs/claim" => {
            trace.claims += 1;
            // The supervisor awaits this response inside claim() before it
            // can observe the shutdown signal on the next loop iteration.
            hub.offered.notify_one();
            return ok(json!({"attempt":{"id":"saved","bot":"demo","lane":"old",
                "config":{"runtime":"pi","synthetic_case":"ok"}}}));
        }
        _ if !path.starts_with("attempts/") => return (StatusCode::NOT_FOUND, Json(json!({}))),
        _ => {}
    }
    let key = headers["idempotency-key"].to_str().unwrap().to_owned();
    let beats = trace.beats;
    trace.posts.push(Post {
        path: path.clone(),
        key,
        bytes,
        beats,
    });
    let count = trace.posts.iter().filter(|row| row.path == path).count();
    match path.as_str() {
        "attempts/saved/events" => ok(json!({"ack_seq":3})),
        "attempts/native/events" => ok(json!({"ack_seq":1})),
        "attempts/denied/complete" => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error":{"code":"invalid_result"}})),
        ),
        "attempts/saved/complete" | "attempts/native/complete" if count <= 2 => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":{"code":"unavailable"}})),
        ),
        _ => ok(json!({"accepted":true})),
    }
}

fn saved() -> Value {
    json!({"outcome":"completed","text":"saved answer","last_seq":3,
           "session":"fixture-thread","error":"opaque extension","usage":{"output":8}})
}

fn seed(root: &Directory, cursor: &str) -> Result<Connection> {
    drop(SideState::open(root)?);
    let db = Connection::open(root.join("runner.sqlite"))?;
    db.execute("INSERT INTO import_cursors VALUES ('demo',?1)", [cursor])?;
    db.execute_batch(
        "INSERT INTO imports VALUES ('demo','item','revision','meeting-id');
         INSERT INTO close_transcript_pending VALUES ('call','item','first','latest');
         INSERT INTO left_out_reported VALUES ('demo','item.txt','stamp');",
    )?;
    Ok(db)
}

fn side_rows(db: &Connection) -> Result<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    for table in [
        "import_cursors",
        "imports",
        "close_transcript_pending",
        "left_out_reported",
    ] {
        let mut statement = db.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
        let mut query = statement.query([])?;
        while let Some(row) = query.next()? {
            rows.push(
                (0..row.as_ref().column_count())
                    .map(|i| row.get(i))
                    .collect::<rusqlite::Result<Vec<String>>>()?,
            );
        }
    }
    Ok(rows)
}

async fn seed_native(store: &Store) -> Result<Vec<Vec<String>>> {
    let before = {
        let db = seed(&store.0, "native-cursor")?;
        db.execute_batch(
            "INSERT INTO attempts VALUES ('native','{}','running',NULL,0);
             INSERT INTO journal_owners VALUES ('native');",
        )?;
        side_rows(&db)?
    };
    let stream = Delivery::default().start(&store.0, "native", |_| std::future::pending())?;
    stream.append("status", json!({"waiting":""})).await?;
    stream.abort().await;
    state::write(
        &store.pending("native")?,
        &json!({"outcome":"completed","text":"native answer"}),
    )?;
    Ok(before)
}

fn check_delivery(posts: &[Post], id: &str, events: Value, result: Value, continuous: bool) {
    let prefix = format!("attempts/{id}/");
    let rows: Vec<_> = posts
        .iter()
        .filter(|p| p.path.starts_with(&prefix))
        .collect();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].path, format!("{prefix}events"));
    assert_eq!(
        rows[0].key,
        if id == "saved" {
            "events:saved:2:3"
        } else {
            "events:native:1:1"
        }
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&rows[0].bytes).unwrap(),
        events
    );
    for row in &rows[1..] {
        assert_eq!(row.path, format!("{prefix}complete"));
        assert_eq!(row.key, format!("complete:{id}"));
        assert_eq!(row.bytes, rows[1].bytes);
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&rows[1].bytes).unwrap(),
        result
    );
    assert_eq!(rows[1].beats, 0);
    assert_eq!(rows[2].beats, 0);
    assert_eq!(rows[3].beats > 0, continuous);
}

async fn exercise(continuous: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let path = temp.path().join("runner.json");
    state::write(&path, &json!({"synthetic":true,"url":url,"capacity":1}))?;
    let config = Config::open(&path)?;
    let store = config.store()?;
    let fixture = store.0.join("legacy-fixture");
    fs::create_dir(&fixture)?;
    fs::write(fixture.join("SYNTHETIC"), compat::MARKER)?;
    let db = seed(&fixture, "fixture-cursor")?;
    db.execute(
        "INSERT INTO attempts VALUES ('saved','{}','uploading',?1,1)",
        [saved().to_string()],
    )?;
    db.execute_batch(
        "INSERT INTO events VALUES
             ('saved',1,'status','{}'),
             ('saved',3,'tokens','{\"output\":8}'),
             ('saved',2,'delta','{\"text\":\"saved answer\"}');",
    )?;
    if continuous {
        db.execute_batch(
            "INSERT INTO attempts VALUES
                 ('denied','{}','running',NULL,0),
                 ('later','{}','running',NULL,0);",
        )?;
    }
    drop(db);
    let source = fixture.join("runner.sqlite");
    let before = fs::read(&source)?;
    let native = if continuous {
        Some(seed_native(&store).await?)
    } else {
        None
    };

    let hub = Arc::new(Hub::default());
    let app = Router::new()
        .route("/api/v2/{*path}", post(respond))
        .route("/api/v2/config", get(|| async { Json(json!({})) }))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .with_state(hub.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let wait = Duration::from_secs(20);
    if continuous {
        let run = supervisor::run(config.clone(), false, hub.offered.notified());
        timeout(wait, run).await??;
        let trace = hub.trace.lock().unwrap();
        assert_eq!(trace.claims, 1);
        assert_eq!(trace.posts.len(), 10);
    } else {
        let result = timeout(wait, Engine::new(&config)?.recover()).await?;
        let error = result.expect_err("two refusals should exhaust one recovery pass");
        assert_eq!(error.downcast_ref::<Refusal>().unwrap().status, 503);
        assert_eq!(hub.trace.lock().unwrap().posts.len(), 3);
        assert_eq!(compat::import_fixture(&store.0)?[0].body, saved());
        timeout(wait, Engine::new(&config)?.recover()).await??;
    }
    assert!(compat::import_fixture(&store.0)?.is_empty());
    timeout(wait, Engine::new(&config)?.recover()).await??;
    server.abort();
    ensure!(fs::read(source)? == before, "fixture changed");
    let trace = hub.trace.lock().unwrap();
    let posts = &trace.posts;
    assert_eq!(posts.len(), if continuous { 10 } else { 4 });
    check_delivery(
        posts,
        "saved",
        json!({"events":[
            {"seq":2,"kind":"delta","payload":{"text":"saved answer"}},
            {"seq":3,"kind":"tokens","payload":{"output":8}}
        ]}),
        saved(),
        continuous,
    );
    if let Some(rows) = native {
        let result = json!({"outcome":"completed","text":"native answer","last_seq":1});
        check_delivery(
            posts,
            "native",
            json!({"events":[{"seq":1,"kind":"status","payload":{"waiting":""}}]}),
            result.clone(),
            true,
        );
        for id in ["denied", "later"] {
            let path = format!("attempts/{id}/complete");
            let post = posts.iter().find(|p| p.path == path).unwrap();
            assert_eq!(post.beats, 0);
            assert_eq!(post.key, format!("complete:{id}"));
            assert_eq!(
                serde_json::from_slice::<Value>(&post.bytes)?,
                json!({"outcome":"interrupted","text":"Runner restarted during execution","last_seq":0})
            );
        }
        let marker = store.0.join("delivery/denied.refused");
        assert_eq!(state::read::<Value>(&marker)?, json!({"status":422}));
        assert!(compat::complete(&store.0, "denied").is_err());
        assert!(!store.pending("saved")?.try_exists()?);
        assert!(!store.done("saved")?.try_exists()?);
        assert!(!store.pending("native")?.try_exists()?);
        assert_eq!(state::read::<Value>(&store.done("native")?)?, result);
        let db = Connection::open(store.0.join("runner.sqlite"))?;
        assert_eq!(side_rows(&db)?, rows);
        let synced: bool = db.query_row(
            "SELECT count(*)=1 AND min(id)='native' AND min(phase)='synced' AND min(ack)=1
             FROM attempts",
            [],
            |r| r.get(0),
        )?;
        assert!(synced);
    }
    Ok(())
}

#[tokio::test]
async fn imported_and_native_completions_recover_in_one_continuous_run() -> Result<()> {
    exercise(true).await
}

#[tokio::test]
async fn exhausted_single_pass_preserves_imported_completion_for_restart() -> Result<()> {
    exercise(false).await
}

#[test]
fn native_result_reserves_its_id_even_without_event_rows() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store(temp.path().to_owned());
    let fixture = store.0.join("legacy-fixture");
    fs::create_dir(&fixture)?;
    fs::write(fixture.join("SYNTHETIC"), compat::MARKER)?;
    let db = seed(&fixture, "fixture-cursor")?;
    db.execute_batch("INSERT INTO attempts VALUES ('same','{}','running',NULL,0);")?;
    drop(db);
    fs::create_dir(store.0.join("pending"))?;
    fs::create_dir(store.0.join("done"))?;
    let native = json!({"outcome":"completed","text":"first result","last_seq":0});
    state::write(&store.pending("same")?, &native)?;
    assert!(compat::import_fixture(&store.0).is_err());
    assert_eq!(state::read::<Value>(&store.pending("same")?)?, native);
    store.finish("same")?;
    assert!(compat::import_fixture(&store.0).is_err());
    assert_eq!(state::read::<Value>(&store.done("same")?)?, native);
    assert!(!store.0.join("delivery/same.jsonl").try_exists()?);
    Ok(())
}
