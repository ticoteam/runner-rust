//! Drive the public run loop and its disposable watcher children. The server
//! sees synthetic grants and reports only.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::services::events;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{process::Command, sync::Barrier, time::timeout};

#[derive(Default)]
struct Record {
    reports: Mutex<Vec<(String, Value)>>,
    diagnostics: Mutex<Vec<String>>,
    grants: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    claims: AtomicUsize,
    rendezvous: Option<Barrier>,
    refuse_first: bool,
}

type Shared = Arc<Record>;

async fn grant(
    State(log): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    assert_eq!(query["bot"], "ops");
    let active = log.active.fetch_add(1, SeqCst) + 1;
    log.peak.fetch_max(active, SeqCst);
    if log.grants.fetch_add(1, SeqCst) < 3
        && let Some(barrier) = &log.rendezvous
    {
        barrier.wait().await;
    }
    Json(json!({"credentials":[
        {"kind":"env","env":"WATCHER_KEY","value":"mock-watcher-value"},
        {"kind":"env","env":"HUB_TOKEN","value":"synthetic-denied"}
    ]}))
}

async fn report(
    State(log): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    log.active.fetch_sub(1, SeqCst);
    let mut rows = log.reports.lock().unwrap();
    rows.push((
        headers["idempotency-key"].to_str().unwrap().to_owned(),
        body,
    ));
    let status = if log.refuse_first && rows.len() == 1 {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (status, Json(json!({})))
}

async fn claim(State(log): State<Shared>) -> Json<Value> {
    if log.claims.fetch_add(1, SeqCst) == 0
        && let Some(barrier) = &log.rendezvous
    {
        barrier.wait().await;
    }
    Json(json!({"attempt":null}))
}

async fn exercise(specs: Value, record: Record, starts: usize) -> Result<Shared> {
    let log = Arc::new(record);
    let row = json!({"bot":"ops","state":"active","config":{"runtime":"pi","watchers":specs}});
    let mut parked = row.clone();
    parked["bot"] = json!("parked");
    parked["onboarding_state"] = json!("needs_setup");
    let assignments = json!([row, row, parked]);
    let app = Router::new()
        .route(
            "/api/v2/runners/assignments",
            get(move || async move { Json(assignments) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .route(
            "/api/v2/runners/heartbeat",
            post(|| async { Json(json!({})) }),
        )
        .route("/api/v2/jobs/claim", post(claim))
        .route("/api/v2/runner-watcher-credentials", get(grant))
        .route("/api/v2/runners/watchers", post(report))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    std::fs::write(
        &path,
        json!({"synthetic":true,"capacity":1,"url":origin}).to_string(),
    )?;
    for _ in 0..starts {
        let result = timeout(
            Duration::from_secs(15),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .current_dir(root.path())
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .env("HUB_TOKEN", "synthetic-parent-only")
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .arg("--config")
                .arg(&path)
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        ensure!(
            result.status.success(),
            "runner exited {:?}",
            result.status.code()
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        ensure!(!stderr.contains("mock-watcher-value"));
        log.diagnostics.lock().unwrap().extend(
            stderr
                .lines()
                .filter_map(|line| line.strip_prefix("tico-runner: watcher "))
                .map(str::to_owned),
        );
    }
    server.abort();
    Ok(log)
}

#[tokio::test]
async fn refused_cursor_replays_across_restarts_even_on_nonzero_exit() -> Result<()> {
    let log = exercise(
        json!([{"name":"w","run":"fixture/failure","every":"1m"}]),
        Record {
            refuse_first: true,
            ..Record::default()
        },
        3,
    )
    .await?;
    assert_eq!(log.grants.load(SeqCst), 3);
    assert_eq!(
        *log.diagnostics.lock().unwrap(),
        [
            "ops/w report not accepted (503)",
            "ops/w exited 3: scan 1 grant [redacted]",
            "ops/w exited 3: scan 2 grant [redacted]"
        ]
    );
    let rows = log.reports.lock().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, rows[1].0);
    assert_ne!(rows[1].0, rows[2].0);
    for ((_, body), cursor) in rows.iter().zip([1, 1, 2]) {
        assert_eq!(body["bot"], "ops");
        assert_eq!(body["name"], "w");
        assert_eq!(body["every"], 60);
        assert_eq!(body["exit"], 3);
        assert_eq!(body["timed_out"], false);
        assert_eq!(body["output"], format!("scan {cursor} grant [redacted]"));
        assert_eq!(
            body["events"],
            json!([{
                "op":"task","key":format!("scan:{cursor}"),"title":"[redacted]"
            }])
        );
        assert!(!body.to_string().contains("mock-watcher-value"));
        for field in ["started", "finished"] {
            assert!(body[field].as_str().unwrap().ends_with('Z'));
        }
    }
    Ok(())
}

#[tokio::test]
async fn three_workers_allow_claims_and_drain_before_once_exits() -> Result<()> {
    // Hold the first three grant requests until the claim arrives. Serial
    // execution or awaiting the workers in the heartbeat would deadlock.
    let log = exercise(
        json!([
            {"name":"normal","run":"fixture/scan","every":60},
            {"name":"late","run":"fixture/slow","every":60,"timeout":1},
            {"name":"full","run":"fixture/overflow","every":60},
            {"name":"queued","run":"fixture/scan","every":60},
            {"name":"disabled","run":"fixture/scan","enabled":false,"every":60},
            {"name":"unknown","run":"other/program","every":60}
        ]),
        Record {
            rendezvous: Some(Barrier::new(4)),
            ..Record::default()
        },
        1,
    )
    .await?;
    assert_eq!(log.grants.load(SeqCst), 4);
    assert_eq!(log.peak.load(SeqCst), 3);
    assert_eq!(log.active.load(SeqCst), 0);
    assert_eq!(*log.diagnostics.lock().unwrap(), ["ops/late timed out"]);
    let rows = log.reports.lock().unwrap();
    assert_eq!(rows.len(), 4);
    let find = |name: &str| &rows.iter().find(|(_, row)| row["name"] == name).unwrap().1;
    for name in ["normal", "queued"] {
        assert_eq!(find(name)["exit"], 0);
        assert_eq!(find(name)["events"][0]["key"], "scan:1");
    }
    let slow = find("late");
    assert_eq!(slow["exit"], -9);
    assert_eq!(slow["timed_out"], true);
    assert_eq!(slow["output"], "scan 1 grant [redacted]");
    let start = chrono::DateTime::parse_from_rfc3339(slow["started"].as_str().unwrap())?;
    let finish = chrono::DateTime::parse_from_rfc3339(slow["finished"].as_str().unwrap())?;
    assert!((finish - start).num_milliseconds() >= 900);
    let full = find("full");
    assert_eq!(full["exit"], 0);
    assert_eq!(full["events"].as_array().unwrap().len(), 50);
    assert_eq!(full["output"], "x".repeat(2000));
    Ok(())
}

#[test]
fn event_lines_include_unicode_and_lone_carriage_returns() {
    let input = "log\rtico-event {\"op\":\"done\",\"key\":\"ok\"}\u{2028}tail\r\n";
    let (rows, log) = events(input);
    assert_eq!(rows, [json!({"op":"done","key":"ok"})]);
    assert_eq!(log, "log\ntail");
}
