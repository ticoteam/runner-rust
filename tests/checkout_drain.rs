//! A fake hub drives a single running supervisor through a contended Git
//! checkout. Only the test owns the competing lock, including across drain.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{jobs::Jobs, state::Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{Notify, mpsc, oneshot},
    time::{Instant, timeout},
};

struct Request {
    path: String,
    body: Value,
    reply: oneshot::Sender<Value>,
}

impl Request {
    fn answer(self, value: Value) {
        self.reply.send(value).expect("runner abandoned request");
    }
}

type Queue = mpsc::UnboundedSender<Request>;

async fn post_request(
    State(queue): State<Queue>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    match path.as_str() {
        "runners/heartbeat" => Json(json!({"turns_at_once":1})),
        _ if path.ends_with("/inputs") => Json(json!({"messages":[]})),
        "jobs/claim" | "synthetic/update" => exchange(queue, path, body).await,
        _ if path.starts_with("attempts/") => exchange(queue, path, body).await,
        _ => Json(json!({})),
    }
}

async fn exchange(queue: Queue, path: String, body: Value) -> Json<Value> {
    let (reply, result) = oneshot::channel();
    let _ = queue.send(Request { path, body, reply });
    Json(result.await.unwrap_or(Value::Null))
}

struct Hub {
    requests: mpsc::UnboundedReceiver<Request>,
    notice: Arc<Notify>,
}

impl Hub {
    async fn next(&mut self, expected: &str) -> Result<Request> {
        let request = timeout(Duration::from_secs(12), self.requests.recv())
            .await
            .with_context(|| format!("waiting for {expected}"))?
            .context("hub closed")?;
        assert_eq!(request.path, expected);
        Ok(request)
    }

    async fn offer(&mut self, id: &str, link: Option<&Value>, renew: bool) -> Result<Instant> {
        let ask = self
            .next("jobs/claim")
            .await
            .with_context(|| format!("offering {id}"))?;
        // At capacity one the successor can only be offered after the
        // supervisor joined the previous task and removed its lane.
        assert_eq!(ask.body["busy_lanes"], json!([]));
        let mut row = json!({"id":id,"bot":"demo","lane":"main","conversation":{"id":"room"},
            "lease_seconds":60,"start_reserved":true,"start_reservation_seconds":30,
            "message":{"id":id,"body":"answer","from_actor":"human:reader"},
            "config":{"repo":"acme/demo","runtime":"codex","model":"synthetic","synthetic_case":"checkout"}});
        if let Some(link) = link {
            row["lane"] = json!("task:issue");
            row["task"] = json!({"id":"issue"});
            row["worktree"] = link.clone();
        }
        if renew {
            row["lease_seconds"] = json!(8);
            row["start_reservation_seconds"] = json!(2);
        }
        let offered = Instant::now();
        ask.answer(json!({"attempt":row}));
        Ok(offered)
    }

    async fn settle(&mut self, id: &str) -> Result<(Vec<Value>, Value)> {
        let mut events = Vec::new();
        loop {
            let request = timeout(Duration::from_secs(12), self.requests.recv())
                .await?
                .context("missing settlement")?;
            if request.path == format!("attempts/{id}/complete") {
                let done = request.body.clone();
                assert_eq!(done["last_seq"], events.len());
                request.answer(json!({"accepted":true}));
                return Ok((events, done));
            }
            assert_eq!(request.path, format!("attempts/{id}/events"));
            for event in request.body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], events.len() + 1);
                events.push(event.clone());
            }
            request.answer(json!({"ack_seq":events.len()}));
        }
    }

    async fn drive(&mut self, lock: fs::File, link: Option<&Value>, drain: bool) -> Result<()> {
        let start = self.offer("blocked", link, !drain).await?;
        let wait = self.next("attempts/blocked/start-place").await?;
        assert_eq!(wait.body, json!({"waiting":"pre-start requirements"}));
        wait.answer(json!({"reserved":false}));

        let id = if drain {
            self.notice.notify_one();
            let (events, returned) = self.settle("blocked").await?;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["kind"], "status");
            assert_eq!(events[0]["payload"]["planned_drain"], true);
            assert_eq!(returned["outcome"], "interrupted");
            assert_eq!(returned["yielded"], true);

            // Refusal must resume admission without a new notice or the
            // 15-second maintenance tick. Leave the 12-second bound in place.
            // The first attempt must have returned with the lock still held.
            let update = self.next("synthetic/update").await?;
            assert_eq!(update.body["release"], "2.0.0");
            update.answer(json!({"accepted":false,"error":"fixture declined update"}));
            lock.unlock()?;
            self.offer("successor", link, false).await?;
            "successor"
        } else {
            let renewal = self.next("attempts/blocked/renew").await?;
            assert!(start.elapsed() > Duration::from_secs(2));
            renewal.answer(json!({"lease_seconds":60}));
            lock.unlock()?;
            let fresh = self.next("attempts/blocked/start-place").await?;
            assert_eq!(fresh.body, json!({}));
            fresh.answer(json!({"reserved":true}));
            "blocked"
        };
        self.next(&format!("attempts/{id}/started"))
            .await?
            .answer(json!({"started":true}));
        let (_, done) = self.settle(id).await?;
        assert_eq!(done["outcome"], "completed");
        assert_eq!(done["text"], if link.is_some() { "task" } else { "base" });
        self.next("jobs/claim")
            .await?
            .answer(json!({"attempt":null}));
        Ok(())
    }
}

async fn exercise(task: bool, drain: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let path = root.path().join("runner.json");
    fs::write(
        &path,
        json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
    )?;
    let store = Config::open(&path)?.store()?;
    let jobs = Jobs::new(&store.0)?;
    let link = json!({"repo":"acme/demo","link_id":"link","branch":"feature",
        "path":"tasks/issue","task_id":"issue","files":{"file":"base"}});
    for op in ["seed", "sync"] {
        jobs.worktree(op, &link).await?;
    }
    if task {
        jobs.worktree("add", &link).await?;
    }
    let key = format!("{:x}", Sha256::digest(b"repository:acme/demo"));
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(store.0.join(format!("jobs/locks/{key}.lock")))?;
    lock.try_lock()?;

    let (queue, requests) = mpsc::unbounded_channel();
    let mut hub = Hub {
        requests,
        notice: Arc::default(),
    };
    let notice = hub.notice.clone();
    let app = Router::new()
        .route("/api/v2/{*path}", post(post_request))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"runner_drain":true,"planned_drain":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route(
            "/api/v2/runners/me/events",
            get(move || async move {
                notice.notified().await;
                "event: ready\ndata: {\"seq\":1,\"release\":\"2.0.0\"}\n\n"
            }),
        )
        .with_state(queue);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut child = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .env("TICO_FLIGHT_RECORDER", "1")
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root.path())
        .kill_on_drop(true)
        .arg("--config")
        .arg(path)
        .args(["run", "--once"])
        .spawn()?;
    let result = async {
        hub.drive(lock, task.then_some(&link), drain).await?;
        ensure!(
            timeout(Duration::from_secs(12), child.wait())
                .await??
                .success(),
            "runner failed"
        );
        assert!(hub.requests.is_empty());
        let records = fs::read_to_string(store.0.join("flight.ndjson"))?;
        let mut turns = Vec::new();
        for line in records.lines() {
            let row: Value = serde_json::from_str(line)?;
            if row["kind"] == "runner.turn" {
                let ran = !drain || row["attempt"] == "successor";
                assert_eq!(row["settled"], true);
                for phase in ["harness_spawned", "acknowledged"] {
                    assert_eq!(row["phases"][phase].is_u64(), ran, "{phase}");
                }
                turns.push(row["attempt"].clone());
            }
        }
        let mut expected = vec![json!("blocked")];
        if drain {
            expected.push(json!("successor"));
        }
        assert_eq!(turns, expected);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    server.abort();
    if result.is_err() {
        let _ = child.kill().await;
    }
    result.with_context(|| format!("task={task}, drain={drain}"))
}

#[tokio::test]
async fn a_drained_checkout_releases_the_lane_for_a_successor_in_the_same_runner() -> Result<()> {
    for task in [false, true] {
        exercise(task, true).await?;
    }
    Ok(())
}

#[tokio::test]
async fn checkout_wait_renews_the_lease_and_reacquires_a_start_after_the_original_grant_expires()
-> Result<()> {
    for task in [false, true] {
        exercise(task, false).await?;
    }
    Ok(())
}
