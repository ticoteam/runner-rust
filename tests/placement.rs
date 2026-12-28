use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use runner_rust::{
    perf::MemoryReading,
    placement::{Claims, Lane, Pressure, Start, managed, renew, routine},
    state::{self, Config},
    turn::{Control, Engine},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};

#[test]
fn explicit_lanes_session_roots_and_maintenance() -> Result<()> {
    let mut row = json!({"bot":"bot:ops","task":{"id":"child","session_task_id":"parent"}});
    let lane = Lane::of(&row)?;
    assert_eq!(lane.key(), "ops|task:parent");
    assert!(lane.blocks("ops", "parent"));
    assert!(lane.blocks("bot:ops", "child"));
    assert!(!lane.blocks("ops", "other"));
    assert!(lane.blocks("ops", ""));
    assert!(!lane.blocks("qa", "parent"));
    row["config"] = json!({"session":"bot"});
    let main = Lane::of(&row)?;
    assert_eq!(main.key(), "ops|main");
    assert!(main.blocks("ops", "other"));
    row["task"]["private"] = json!(1);
    assert_eq!(Lane::of(&row)?, lane);
    row["task"]["private"] = json!(false);
    row["conversation"] = json!({"root_id":"root","audience_class":"private"});
    assert_eq!(Lane::of(&row)?, lane);
    row["make_page"] = json!({"task":{}});
    assert_eq!(Lane::of(&row)?, main);
    row["lane"] = json!("entity:desk");
    assert_eq!(Lane::of(&row)?.key(), "ops|entity:desk");
    assert!(Lane::of(&json!({"bot":"invalid|bot"})).is_err());
    Ok(())
}

#[test]
fn the_reserved_place_accepts_people_and_their_carriers() {
    let mut row = json!({"message":{"from_actor":"human:one"}});
    assert!(!routine(&row));
    row["message"] = json!({"sender_id":"keeper","refs":{"from":"human:one","carries":"m"}});
    assert!(!routine(&row));
    row["message"]["refs"]["carries"] = Value::Null;
    assert!(routine(&row));
    row["message"]["sender_id"] = json!("bot:other");
    row["message"]["refs"]["carries"] = json!("m");
    assert!(routine(&row));
    assert!(!managed(&row));
    row["start_reservation_seconds"] = json!(180);
    assert!(managed(&row));
}

#[test]
fn independent_pressure_thresholds_survive_missing_samples() {
    let pressure = Pressure::default();
    for (mem_pct, psi_some10, wait) in [
        (Some(84.), Some(9.), None),
        (Some(85.), Some(9.), Some(85)),
        (None, None, None),
        (Some(80.), None, Some(80)),
        (Some(79.), Some(10.), Some(79)),
        (None, Some(5.), Some(5)),
        (Some(81.), Some(4.9), None),
    ] {
        pressure.sample(MemoryReading {
            mem_pct,
            psi_some10,
        });
        assert_eq!(pressure.waiting(), wait);
    }
}

#[derive(Debug, PartialEq)]
struct Post {
    path: String,
    key: String,
    body: Value,
}

struct Script {
    replies: VecDeque<(u16, Value)>,
    posts: Vec<Post>,
}

type Trace = Arc<Mutex<Script>>;

async fn respond(
    State(trace): State<Trace>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut trace = trace.lock().unwrap();
    trace.posts.push(Post {
        path,
        key: headers["idempotency-key"].to_str().unwrap().to_owned(),
        body,
    });
    let (code, reply) = trace.replies.pop_front().unwrap_or((400, Value::Null));
    (StatusCode::from_u16(code).unwrap(), Json(reply))
}

struct Fixture {
    engine: Engine,
    trace: Trace,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(replies: Vec<(u16, Value)>) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("runner.json");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        state::write(&path, &json!({"synthetic":true,"url":url,"capacity":1}))?;
        let engine = Engine::new(&Config::open(&path)?)?;
        let trace = Arc::new(Mutex::new(Script {
            replies: replies.into(),
            posts: Vec::new(),
        }));
        let app = Router::new()
            .route("/api/v2/{*path}", post(respond))
            .with_state(trace.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            engine,
            trace,
            server,
            _dir: dir,
        })
    }
}

async fn elapse(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn lane_refusal_retries_by_bot_and_expires() -> Result<()> {
    let f = Fixture::new(vec![
        (422, json!({"detail":"body.busy_lanes: extra inputs"})),
        (200, json!({})),
        (200, json!({})),
        (200, json!({})),
    ])
    .await?;
    let mut claims = Claims::default();
    assert!(!claims.available(1, 1));
    claims.advertise(Some(true));
    assert!(claims.available(1, 1));
    assert!(!claims.available(2, 1));
    assert!(!claims.available(0, 0));
    let task = Lane::of(&json!({"bot":"ops","task":{"id":"t"}}))?;
    let main = Lane::of(&json!({"bot":"ops"}))?;
    for delay in [0, 590, 11] {
        if delay > 0 {
            elapse(delay).await;
        }
        claims
            .next(&f.engine.hub, [&task, &main, &task], ["z", "a", "z"], true)
            .await?;
    }
    let trace = f.trace.lock().unwrap();
    let calls = &trace.posts;
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[0].body,
        json!({"busy_bots":["a","z"],"next_run":true,
        "busy_lanes":["ops|main","ops|task:t"],"start_places":true})
    );
    assert_eq!(
        calls[1].body,
        json!({"busy_bots":["a","ops","z"],"next_run":true})
    );
    assert_eq!(calls[2].body, calls[1].body);
    assert_eq!(calls[3].body, calls[0].body);
    assert!(calls.windows(2).all(|w| w[0].key != w[1].key));
    Ok(())
}

#[tokio::test]
async fn rollback_drops_only_places_after_one_legacy_poll() -> Result<()> {
    let f = Fixture::new(vec![
        (422, json!({"detail":"body.start_places: extra inputs"})),
        (200, json!({})),
        (200, json!({})),
    ])
    .await?;
    let mut claims = Claims::default();
    claims.advertise(Some(true));
    for _ in 0..2 {
        claims.next(&f.engine.hub, [], [], true).await?;
    }
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts[0].body["start_places"], true);
    assert_eq!(trace.posts[1].body, json!({"next_run":true,"busy_bots":[]}));
    assert_eq!(
        trace.posts[2].body,
        json!({"next_run":true,"busy_bots":[],"busy_lanes":[]})
    );
    Ok(())
}

#[tokio::test]
async fn drain_replay_discards_a_grant_and_never_creates_a_new_lease() -> Result<()> {
    let f = Fixture::new(vec![
        (503, json!({})),
        (
            200,
            json!({"attempt":{"id":"late","start_reserved":true,"start_reservation_seconds":180}}),
        ),
        (503, json!({})),
    ])
    .await?;
    let mut claims = Claims::default();
    let hub = &f.engine.hub;
    claims.advertise(Some(true));
    assert!(claims.next(hub, [], [], true).await?.is_none());
    assert!(claims.pending());
    claims.advertise(None);
    let recovered = claims.next(hub, [], ["ops"], false).await?.unwrap().0;
    let attempt = recovered.attempt.unwrap();
    assert_eq!(attempt["id"], "late");
    assert!(!attempt.contains_key("start_reserved"));
    assert!(!claims.pending());
    assert!(claims.next(hub, [], [], false).await?.is_none());
    assert!(claims.next(hub, [], [], true).await?.is_none());
    elapse(61).await;
    assert!(!claims.pending());
    assert!(claims.next(hub, [], [], false).await?.is_none());
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 3);
    assert_eq!(trace.posts[0], trace.posts[1]);
    assert_ne!(trace.posts[0].key, trace.posts[2].key);
    Ok(())
}

#[tokio::test]
async fn start_grant_ages_releases_and_reports_real_allocation() -> Result<()> {
    let f = Fixture::new(vec![
        (200, json!({"reserved":true})),
        (200, json!({"reserved":true})),
        (200, json!({"stop":true,"reserved":true})),
    ])
    .await?;
    let (_send, mut control) = watch::channel(Control::Run);
    let attempt = json!({"start_reservation_seconds":180,"start_reserved":true});
    let mut start = Start::new(&attempt, true);
    assert!(start.acquire(&f.engine, "a", &mut control).await?);
    assert!(f.trace.lock().unwrap().posts.is_empty());
    elapse(31).await;
    assert!(start.acquire(&f.engine, "a", &mut control).await?);
    start.allocated();
    start.release();
    f.engine.pressure.sample(MemoryReading {
        mem_pct: Some(95.),
        psi_some10: None,
    });
    assert!(start.acquire(&f.engine, "a", &mut control).await?);
    start.release();
    assert!(!start.acquire(&f.engine, "a", &mut control).await?);
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 3);
    assert!(
        trace
            .posts
            .iter()
            .all(|p| p.path == "attempts/a/start-place")
    );
    assert_eq!(trace.posts[0].body, json!({}));
    assert_eq!(trace.posts[1].body, json!({"harness_allocated":true}));
    Ok(())
}

#[tokio::test]
async fn pressure_releases_a_grant_and_negotiates_older_wait_reasons() -> Result<()> {
    let f = Fixture::new(vec![
        (422, json!({})),
        (200, json!({"reserved":false})),
        (200, json!({"reserved":true})),
    ])
    .await?;
    let (_send, mut control) = watch::channel(Control::Run);
    let mut start = Start::new(&json!({"start_reserved":true}), true);
    assert!(start.acquire(&f.engine, "b", &mut control).await?);
    f.engine.pressure.sample(MemoryReading {
        mem_pct: Some(86.),
        psi_some10: None,
    });
    let clear = async {
        while f.trace.lock().unwrap().posts.len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let held = f.engine.slots.acquire(false).await;
        f.engine.pressure.sample(MemoryReading::default());
        drop(held);
    };
    let admitted = timeout(Duration::from_secs(4), async {
        tokio::join!(start.acquire(&f.engine, "b", &mut control), clear)
    })
    .await?;
    assert!(admitted.0?);
    let trace = f.trace.lock().unwrap();
    assert_eq!(
        trace.posts[0].body,
        json!({"waiting":"computer busy: memory 86%"})
    );
    assert_eq!(
        trace.posts[1].body,
        json!({"waiting":"pre-start requirements"})
    );
    assert_eq!(trace.posts[2].body, json!({}));
    Ok(())
}

#[tokio::test]
async fn a_reasoned_stop_survives_a_transient_renewal_failure() -> Result<()> {
    let f = Fixture::new(vec![
        (503, json!({})),
        (
            200,
            json!({"stop":true,"stop_reason":"paused","lease_seconds":60}),
        ),
    ])
    .await?;
    let (send, mut control) = watch::channel(Control::Run);
    let run = renew(f.engine.hub.clone(), "c".to_owned(), send, 2.);
    timeout(Duration::from_secs(4), async {
        tokio::select! {
            _ = run => panic!("lease lost"),
            _ = control.changed() => assert_eq!(*control.borrow(), Control::Stop("paused".into())),
        }
    })
    .await?;
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 2);
    assert!(
        trace
            .posts
            .iter()
            .all(|p| p.path == "attempts/c/renew" && p.body == json!({}))
    );
    Ok(())
}

#[tokio::test]
async fn invalid_initial_lease_cannot_spend_a_cached_grant() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    for (id, lease) in [("expired", json!(0)), ("invalid", json!("unknown"))] {
        let (signal, seen) = watch::channel(Control::Run);
        let attempt = json!({"id":id,"bot":"ops","lease_seconds":lease,
            "start_reserved":true,"start_reservation_seconds":180});
        f.engine.run(attempt, signal, Arc::default(), true).await?;
        assert_eq!(*seen.borrow(), Control::Lost);
        assert!(f.engine.store.done(id)?.exists());
    }
    assert!(f.trace.lock().unwrap().posts.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_parked_grant_stops_on_definitive_lease_loss() -> Result<()> {
    let f = Fixture::new(vec![
        (200, json!({"reserved":false})),
        (409, json!({"error":{"code":"stale_lease"}})),
    ])
    .await?;
    let (signal, seen) = watch::channel(Control::Run);
    let attempt =
        json!({"id":"parked","bot":"ops","lease_seconds":1,"start_reservation_seconds":180});
    timeout(
        Duration::from_secs(3),
        f.engine.run(attempt, signal, Arc::default(), true),
    )
    .await??;
    assert_eq!(*seen.borrow(), Control::Lost);
    assert!(f.engine.store.done("parked")?.exists());
    assert!(!f.engine.store.pending("parked")?.exists());
    let trace = f.trace.lock().unwrap();
    let paths: Vec<_> = trace.posts.iter().map(|post| post.path.as_str()).collect();
    assert_eq!(
        paths,
        ["attempts/parked/start-place", "attempts/parked/renew"]
    );
    Ok(())
}
