//! Each HTTP request is a barrier. The test can hold a response while
//! checking a real repository lock, the worker's permit and the next request.
#![cfg(target_os = "linux")]

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use futures_util::FutureExt;
use runner_rust::{
    hub::Refusal,
    placement::Start,
    state::{self, Config},
    turn::{Control, Engine},
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, timeout},
};

type Reply = (StatusCode, Json<Value>);
type Queue = mpsc::UnboundedSender<Request>;

struct Request {
    op: String,
    body: Value,
    response: oneshot::Sender<Reply>,
}

impl Request {
    fn ok(self, body: Value) {
        self.response.send((StatusCode::OK, Json(body))).unwrap();
    }
}

async fn exchange(queue: Queue, op: String, body: Value) -> Reply {
    let (response, answer) = oneshot::channel();
    queue.send(Request { op, body, response }).unwrap();
    answer
        .await
        .unwrap_or((StatusCode::GONE, Json(Value::Null)))
}

async fn attempt(
    State(queue): State<Queue>,
    Path(op): Path<String>,
    Json(body): Json<Value>,
) -> Reply {
    if op == "inputs" {
        return (StatusCode::OK, Json(json!({"messages":[]})));
    }
    exchange(queue, op, body).await
}

async fn refresh(State(queue): State<Queue>, Json(body): Json<Value>) -> Reply {
    exchange(queue, "refresh".into(), body).await
}

async fn activate(State(queue): State<Queue>) -> Reply {
    exchange(queue, "activate".into(), Value::Null).await
}

struct Rig {
    _dir: tempfile::TempDir,
    engine: Engine,
    requests: mpsc::UnboundedReceiver<Request>,
    server: JoinHandle<()>,
    signal: watch::Sender<Control>,
    worker: JoinHandle<Result<()>>,
    lock: Option<fs::File>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.worker.abort();
        self.server.abort();
    }
}

fn claim() -> Value {
    json!({"id":"turn","bot":"demo","lane":"main","conversation":{"id":"room"},
        "message":{"id":"m","from_actor":"human:fixture","body":"answer"},
        "start_reserved":true,"start_reservation_seconds":180,
        "subscriptions":[{"id":"demo","runtime":"pi","revision":1,"activate":true}],
        "config":{"runtime":"pi","model":"synthetic","template":"absent"}})
}

impl Rig {
    async fn start(row: Value, blocked: bool) -> Result<Self> {
        Self::with_capacity(row, blocked, 1).await
    }

    async fn with_capacity(row: Value, blocked: bool, capacity: usize) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("runner.json");
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        state::write(
            &path,
            &json!({"synthetic":true,"url":url,"capacity":capacity,"integrations":{
                "catalog":{},"python_pi_fixture":true,"accounts":{
                    "subscriptions":[{"id":"demo","runtime":"pi","revision":1,"active":true}]
                }
            }}),
        )?;
        let engine = Engine::new(&Config::open(&path)?)?;
        let lock = if blocked {
            let locks = engine.store.0.join("jobs/locks");
            fs::create_dir_all(&locks)?;
            let key = format!("{:x}", Sha256::digest(b"repository:fixtures/demo"));
            let file = fs::File::create_new(locks.join(format!("{key}.lock")))?;
            file.try_lock()?;
            Some(file)
        } else {
            None
        };
        let (queue, requests) = mpsc::unbounded_channel();
        let app = Router::new()
            .route("/api/v2/bots/demo/template/refresh", post(refresh))
            .route("/api/v2/credential-runtime", get(activate))
            .route("/api/v2/attempts/turn/{op}", post(attempt))
            .route("/api/v2/attempts/peer/{op}", post(attempt))
            .with_state(queue);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let signal = watch::Sender::new(Control::Run);
        let control = signal.clone();
        let runner = engine.clone();
        let worker =
            tokio::spawn(async move { runner.run(row, control, Arc::default(), true).await });
        Ok(Self {
            _dir: dir,
            engine,
            requests,
            server,
            signal,
            worker,
            lock,
        })
    }

    async fn next(&mut self, op: &str) -> Result<Request> {
        let request = timeout(Duration::from_secs(6), self.requests.recv())
            .await
            .with_context(|| format!("timed out waiting for {op}"))?
            .context("hub closed")?;
        assert_eq!(request.op, op);
        Ok(request)
    }

    fn available(&self) -> bool {
        self.engine.slots.acquire(false).now_or_never().is_some()
    }

    async fn release(&mut self) -> Result<Request> {
        let request = self.next("start-place").await?;
        assert_eq!(request.body, json!({"waiting":"pre-start requirements"}));
        assert!(self.available());
        Ok(request)
    }

    async fn ask(&mut self) -> Result<Request> {
        let request = self.next("start-place").await?;
        assert_eq!(request.body, json!({}));
        assert!(!self.available());
        Ok(request)
    }

    async fn finish(&mut self, outcome: &str, text: &str, yielded: bool) -> Result<Vec<Value>> {
        let mut events = vec![];
        let complete = loop {
            let request = timeout(Duration::from_secs(5), self.requests.recv())
                .await?
                .context("missing settlement")?;
            if request.op == "complete" {
                assert_eq!(request.body["outcome"], outcome);
                assert_eq!(request.body["text"], text);
                assert_eq!(request.body["yielded"] == true, yielded);
                assert_eq!(request.body["last_seq"], events.len());
                break request;
            }
            assert_eq!(request.op, "events");
            for event in request.body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], events.len() + 1);
                events.push(event.clone());
            }
            request.ok(json!({"ack_seq":events.len()}));
        };
        let posted = complete.body.clone();
        complete.ok(json!({"accepted":true}));
        timeout(Duration::from_secs(3), &mut self.worker).await???;
        assert!(self.engine.store.done("turn")?.exists());
        assert!(self.available());
        assert!(self.requests.is_empty());
        let db = Connection::open_with_flags(
            self.engine.store.0.join("runner.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let (phase, ack, saved): (String, i64, String) = db.query_row(
            "SELECT phase,ack,completion FROM attempts WHERE id='turn'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(phase, "synced");
        assert_eq!(usize::try_from(ack)?, events.len());
        assert_eq!(serde_json::from_str::<Value>(&saved)?, posted);
        Ok(events)
    }

    async fn complete(&mut self) -> Result<()> {
        self.next("activate")
            .await?
            .ok(json!({"subscription_activated":true,
            "subscriptions":[{"id":"demo","runtime":"pi","revision":1}]}));
        let start = self.next("started").await?;
        assert!(start.body["thread_id"].is_string());
        start.ok(json!({"started":true}));
        let events = self.finish("completed", "Synthetic reply", false).await?;
        assert!(!events.is_empty());
        Ok(())
    }
}

#[tokio::test]
async fn owner_limit_below_and_above_capacity_gates_the_next_request() -> Result<()> {
    let mut rig = Rig::with_capacity(claim(), false, 2).await?;
    let refresh = rig.next("refresh").await?;
    let engine = rig.engine.clone();
    engine.slots.set(1);
    let mut peer = Start::new(&json!({"message":{"from_actor":"human:second"}}), true);
    let mut control = rig.signal.subscribe();
    let mut request = Box::pin(peer.acquire(&engine, "peer", &mut control));
    assert!(
        timeout(Duration::from_millis(100), &mut request)
            .await
            .is_err()
    );
    assert!(rig.requests.is_empty());
    engine.slots.set(2);
    let second = engine.slots.acquire(false).now_or_never().unwrap();
    engine.slots.set(3);
    let (granted, ()) = timeout(Duration::from_secs(4), async {
        tokio::join!(request, async {
            rig.ask().await.unwrap().ok(json!({"reserved":true}));
        })
    })
    .await?;
    assert!(granted?);
    assert!(!rig.available());
    drop((peer, second));
    engine.slots.set(1);
    refresh.ok(json!({}));
    rig.complete().await
}

#[tokio::test]
async fn immediate_and_short_preparation_keep_the_claim_grant() -> Result<()> {
    let mut row = claim();
    row["config"]["template"] = Value::Null;
    Rig::start(row, false).await?.complete().await?;

    let mut rig = Rig::start(claim(), false).await?;
    let refresh = rig.next("refresh").await?;
    assert_eq!(refresh.body, json!({"template":"absent","missing":true}));
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(500)).await;
    tokio::time::resume();
    assert!(!rig.available());
    refresh.ok(json!({}));
    rig.complete().await
}

#[tokio::test]
async fn blocked_lane_progresses_during_release_then_waits_for_a_fresh_grant() -> Result<()> {
    let mut row = claim();
    row["lease_seconds"] = json!(8);
    row["start_reservation_seconds"] = json!(2);
    let began = Instant::now();
    let mut rig = Rig::start(row, true).await?;
    let release = rig.release().await?;
    assert!(began.elapsed() >= Duration::from_millis(1500));
    let peer = rig.engine.slots.acquire(false).now_or_never().unwrap();
    let renewal = rig.next("renew").await?;
    assert!(began.elapsed() > Duration::from_secs(2));
    assert_eq!(renewal.body, json!({}));
    renewal.ok(json!({"lease_seconds":60}));
    rig.lock.take().unwrap().unlock()?;
    // The old response is still withheld. Checkout must keep making progress.
    rig.next("refresh").await?.ok(json!({}));
    release.ok(json!({"reserved":false}));
    drop(peer);
    rig.ask().await?.ok(json!({"reserved":false}));
    rig.ask().await?.ok(json!({"reserved":true}));
    rig.complete().await
}

#[tokio::test]
async fn refused_release_finishes_failed_preparation_before_returning() -> Result<()> {
    let mut row = claim();
    // The report holds a real lock. The next step will reject this unseeded tree.
    row["worktree"] = json!({"repo":"fixtures/demo"});
    let mut rig = Rig::start(row, false).await?;
    let refresh = rig.next("refresh").await?;
    let release = rig.release().await?;
    let error = json!({"error":{"code":"release_refused","detail":"fixture release failure"}});
    release
        .response
        .send((StatusCode::CONFLICT, Json(error)))
        .unwrap();
    assert!(
        timeout(Duration::from_millis(150), &mut rig.worker)
            .await
            .is_err()
    );
    refresh.ok(json!({}));
    let failure = timeout(Duration::from_secs(3), &mut rig.worker)
        .await??
        .unwrap_err();
    let refusal = failure.downcast_ref::<Refusal>().context("release lost")?;
    assert_eq!(refusal.detail, "fixture release failure");
    assert!(rig.available());
    assert!(rig.requests.is_empty());
    Ok(())
}

#[tokio::test]
async fn stop_interrupts_checkout_without_waiting_for_the_release_reply() -> Result<()> {
    let mut row = claim();
    row["config"]["template"] = Value::Null;
    row["config"]["repo"] = json!("fixtures/demo");
    let mut rig = Rig::start(row, true).await?;
    let _pending = rig.release().await?;
    rig.signal.send_replace(Control::Stop("paused".into()));
    let events = rig.finish("interrupted", "paused", false).await?;
    assert!(events.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_stop_in_the_release_response_prevents_more_preparation() -> Result<()> {
    let mut rig = Rig::start(claim(), true).await?;
    rig.release()
        .await?
        .ok(json!({"reserved":false,"stop":true}));
    assert!(rig.finish("interrupted", "", false).await?.is_empty());
    assert_eq!(*rig.signal.borrow(), Control::Interrupt);
    Ok(())
}

#[tokio::test]
async fn drain_returns_a_blocked_task_or_a_pending_regrant_once() -> Result<()> {
    for blocked in [true, false] {
        let mut row = claim();
        if blocked {
            row["lane"] = json!("task:issue");
            row["task"] = json!({"id":"issue"});
            row["config"]["template"] = Value::Null;
            row["config"]["repo"] = json!("fixtures/demo");
        }
        let mut rig = Rig::start(row, true).await?;
        rig.release().await?.ok(json!({"reserved":false}));
        let _pending = if blocked {
            None
        } else {
            rig.lock.take().unwrap().unlock()?;
            rig.next("refresh").await?.ok(json!({}));
            Some(rig.ask().await?)
        };
        rig.signal.send_replace(Control::Drain { safe: true });
        let events = rig.finish("interrupted", "", true).await?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["kind"], "status");
        assert_eq!(events[0]["payload"]["planned_drain"], true);
        assert!(events[0]["payload"]["yielded"].is_string());
    }
    Ok(())
}
