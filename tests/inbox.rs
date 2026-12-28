//! Synthetic-only loopback exercise. Never print child output or job payloads.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use runner_rust::{hub::Hub, services::inbox::Inbox};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, sync::Notify, task::JoinHandle, time::timeout};

#[derive(Default)]
struct Queue {
    jobs: Mutex<VecDeque<Value>>,
    results: Mutex<Vec<Value>>,
    caps: Mutex<Value>,
    polls: AtomicUsize,
    claims: AtomicUsize,
    hold: bool,
    entered: Notify,
    release: Notify,
    reject: bool,
    missing: bool,
}

type Shared = Arc<Queue>;

async fn login(State(q): State<Shared>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    assert!(body == json!({"live":[]}));
    q.polls.fetch_add(1, SeqCst);
    let status = if q.missing {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::OK
    };
    (
        status,
        Json(json!({"inbox_rewrites":true,"tokens":["ignored"]})),
    )
}

async fn claim(State(q): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    assert!(body == json!({}));
    if q.claims.fetch_add(1, SeqCst) == 0 && q.hold {
        q.entered.notify_one();
        q.release.notified().await;
    }
    let job = q.jobs.lock().unwrap().pop_front();
    Json(json!({"job":job}))
}

async fn complete(State(q): State<Shared>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    q.results.lock().unwrap().push(body);
    let status = if q.reject {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::OK
    };
    (status, Json(json!({})))
}

async fn server(q: &Shared) -> Result<(String, JoinHandle<()>)> {
    let app = Router::new()
        .route("/api/v2/runner-claude-logins", post(login))
        .route("/api/v2/runner-inbox-rewrites/claim", post(claim))
        .route("/api/v2/runner-inbox-rewrites/complete", post(complete))
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route(
            "/api/v2/runners/heartbeat",
            post(
                |State(q): State<Shared>, Json(body): Json<Value>| async move {
                    *q.caps.lock().unwrap() = body["capabilities"].clone();
                    Json(json!({}))
                },
            ),
        )
        .route(
            "/api/v2/jobs/claim",
            post(|State(q): State<Shared>| async move {
                // If the supervisor waits for the drain inline, neither
                // job claim can complete.
                q.release.notify_one();
                Json(json!({"attempt":null}))
            }),
        )
        .with_state(q.clone());
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", socket.local_addr()?);
    Ok((
        url,
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() }),
    ))
}

fn job(kind: &str, case: &str) -> Value {
    let (runtime, model) = match kind {
        "claude_token" | "claude_login" => ("claude", "claude-haiku-5-5"),
        "codex_login" => ("codex", "gpt-example"),
        _ => ("antigravity", "gemini-example"),
    };
    json!({"id":format!("{kind}-{case}"),"source":"[1,2,3]","system":"fixture-only-instruction",
        "model":model,"fixture":case,"subscription":{"synthetic":true,"runtime":runtime,"kind":kind}})
}

async fn exercise(q: &Shared, enabled: bool) -> Result<()> {
    let (url, task) = server(q).await?;
    let root = tempfile::tempdir()?;
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({
            "synthetic":true, "capacity":1, "url":url, "integrations":{"inbox_rewrites":enabled}
        })
        .to_string(),
    )?;
    let result = timeout(
        Duration::from_secs(15),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .current_dir(root.path())
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .env("HUB_TOKEN", "parent-only-marker")
            .args(["--config"])
            .arg(config)
            .args(["run", "--once"])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .output(),
    )
    .await??;
    task.abort();
    ensure!(result.status.success(), "runner failed");
    for stream in [result.stdout, result.stderr] {
        let text = String::from_utf8_lossy(&stream);
        ensure!(!text.contains("fixture-only-instruction") && !text.contains("parent-only-marker"));
    }
    for entry in root.path().read_dir()? {
        ensure!(!entry?.file_name().to_string_lossy().starts_with("inbox-"));
    }
    let caps = q.caps.lock().unwrap();
    for cap in ["inbox_rewrites_v1", "inbox_rewrites_v2"] {
        assert_eq!(caps.as_array().unwrap().iter().any(|v| v == cap), enabled);
    }
    Ok(())
}

#[tokio::test]
async fn managed_rewrites_cover_both_versions_and_drain_before_exit() -> Result<()> {
    let q = Arc::new(Queue {
        hold: true,
        ..Queue::default()
    });
    let kinds = [
        "claude_token",
        "claude_login",
        "codex_login",
        "antigravity_login",
    ];
    {
        let mut queue = q.jobs.lock().unwrap();
        queue.extend(kinds.map(|k| job(k, "success")));
        for case in ["tool", "permission", "overflow", "error"] {
            queue.extend(kinds[1..].iter().map(|k| job(k, case)));
        }
        queue.push_back(job("codex_login", "mismatch"));
        queue.push_back(job("antigravity_login", "quota"));
        queue.push_back(job("claude_login", "timeout"));
        let mut bad = job("claude_token", "success");
        bad["subscription"]["value"] = json!("unaccepted");
        queue.push_back(bad);
        let mut bad = job("codex_login", "success");
        bad["synthetic_reply"] = json!({"type":"result","subtype":"success","result":"denied"});
        queue.push_back(bad);
    }
    exercise(&q, true).await?;
    let rows = q.results.lock().unwrap();
    assert_eq!(rows.len(), 21);
    for (i, label) in ["Claude", "Claude", "Codex", "Antigravity"]
        .iter()
        .enumerate()
    {
        assert!(rows[i]["id"] == format!("{}-success", kinds[i]));
        let result: Value = serde_json::from_str(rows[i]["result"].as_str().unwrap())?;
        assert!(result == json!({"ask":"Review 3 synthetic items","context":label}));
    }
    assert!(rows[4..].iter().all(|v| v["result"].is_null()));
    Ok(())
}

#[tokio::test]
async fn disabled_inbox_does_not_poll_or_claim() -> Result<()> {
    let q = Arc::new(Queue::default());
    exercise(&q, false).await?;
    assert_eq!(q.polls.load(SeqCst), 0);
    assert_eq!(q.claims.load(SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn pending_wakes_coalesce_and_closing_refuses_more_work() -> Result<()> {
    for closing in [false, true] {
        let q = Arc::new(Queue {
            hold: true,
            ..Queue::default()
        });
        if closing {
            q.jobs
                .lock()
                .unwrap()
                .push_back(job("codex_login", "success"));
        }
        let (url, server) = server(&q).await?;
        let root = tempfile::tempdir()?;
        let mut inbox = Inbox::new(root.path(), Hub::new(&url)?)?;
        inbox.poll().await;
        timeout(Duration::from_secs(3), q.entered.notified()).await?;
        assert!(inbox.busy());
        assert!(!inbox.trigger());
        assert!(!inbox.trigger());
        if closing {
            inbox.close();
            assert!(!inbox.trigger());
        }
        q.release.notify_one();
        while inbox.busy() {
            timeout(Duration::from_secs(3), inbox.finished()).await?;
        }
        server.abort();
        assert_eq!(q.claims.load(SeqCst), if closing { 1 } else { 2 });
        if closing {
            assert!(
                q.results.lock().unwrap().as_slice()
                    == [json!({"id":"codex_login-success","result":null})]
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn hard_cap_invalid_ids_refused_completion_and_missing_login_route() -> Result<()> {
    for (reject, missing, invalid, claims, completed) in [
        (false, false, false, 24, 24),
        (true, false, false, 1, 1),
        (false, false, true, 1, 0),
        (false, true, false, 0, 0),
    ] {
        let q = Arc::new(Queue {
            reject,
            missing,
            ..Queue::default()
        });
        q.jobs.lock().unwrap().extend(
            (0..25).map(|i| json!({"id":if invalid { String::new() } else { i.to_string() }})),
        );
        let (url, server) = server(&q).await?;
        let root = tempfile::tempdir()?;
        let mut inbox = Inbox::new(root.path(), Hub::new(&url)?)?;
        inbox.poll().await;
        if missing {
            inbox.poll().await;
        }
        inbox.finished().await;
        server.abort();
        assert_eq!(q.polls.load(SeqCst), 1);
        assert_eq!(q.claims.load(SeqCst), claims);
        assert_eq!(q.results.lock().unwrap().len(), completed);
    }
    Ok(())
}

#[tokio::test]
async fn update_pauses_claims_until_a_new_wake() -> Result<()> {
    let q = Arc::new(Queue {
        hold: true,
        ..Queue::default()
    });
    q.jobs.lock().unwrap().push_back(json!({"id":"in-flight"}));
    let (url, server) = server(&q).await?;
    let root = tempfile::tempdir()?;
    let mut inbox = Inbox::new(root.path(), Hub::new(&url)?)?;
    assert!(inbox.trigger());
    timeout(Duration::from_secs(3), q.entered.notified()).await?;
    inbox.pause(true);
    assert!(!inbox.trigger());
    q.release.notify_one();
    inbox.finished().await;
    assert_eq!(q.claims.load(SeqCst), 1);
    assert_eq!(q.results.lock().unwrap().len(), 1);
    inbox.pause(false);
    assert!(inbox.trigger());
    inbox.finished().await;
    server.abort();
    assert_eq!(q.claims.load(SeqCst), 2);
    Ok(())
}
