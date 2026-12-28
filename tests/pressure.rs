//! Exercise the outbox, decoder and supervisor at their public boundaries.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use runner_rust::{
    delivery::{Delivery, Receipt, Upload, notices::Notices},
    hub::{Ack, Claim, Heartbeat, Hub, Place, Refusal, Renewal, Signal},
    state::{self, Config},
    supervisor,
    turn::{Control, Engine},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::{TempDir, tempdir};
use tokio::time::{Instant, advance, timeout};

#[test]
fn optional_capabilities_and_strict_required_fields() -> Result<()> {
    for value in [None, Some(true), Some(false)] {
        let body = value.map_or(json!({}), |v| json!({"model_exit":v}));
        assert_eq!(serde_json::from_value::<Heartbeat>(body)?.model_exit, value);
    }
    let answer: Renewal = serde_json::from_value(json!({
        "lease_seconds": 90, "lease_until": "later", "future": {"extra": 1}
    }))?;
    assert_eq!(answer.lease_seconds, Some(90.0));
    assert!(serde_json::from_value::<Ack>(json!({"ack_seq":"7"})).is_err());
    assert!(serde_json::from_value::<Place>(json!({"stop":false})).is_err());
    Ok(())
}

#[test]
fn current_contract_values_survive_decoding() -> Result<()> {
    let Some(root) = std::env::var_os("REFERENCE") else {
        anyhow::ensure!(std::env::var_os("CI").is_none(), "missing reference");
        return Ok(());
    };
    let fixtures = std::path::PathBuf::from(root).join("contracts/runner/fixtures");
    let read = |name: &str| -> Result<Value> {
        let record: Value = state::read(&fixtures.join(format!("{name}.json")))?;
        Ok(record["answer"].clone())
    };
    let beat: Heartbeat = serde_json::from_value(read("heartbeat.ok")?)?;
    assert_eq!(beat.start_places, Some(true));
    assert_eq!(beat.worktree_record_stamp, Some(true));
    assert!(beat.worktree_actions.is_some());
    let claim: Claim = serde_json::from_value(read("claim.attempt")?)?;
    let job = claim.attempt.context("missing attempt")?;
    for key in ["bot", "id", "token"] {
        assert!(job[key].is_string());
    }
    let pause: Claim = serde_json::from_value(read("claim.paused")?)?;
    assert!(pause.attempt.is_none());
    assert!(pause.paused.is_some_and(|s| !s.is_empty()));
    let renew: Renewal = serde_json::from_value(read("renew.stop")?)?;
    assert!(renew.lease_seconds.is_some());
    assert_eq!(renew.stop, Some(true));
    let ready: Signal = serde_json::from_value(read("runner_events.ready")?)?;
    assert!(ready.seq.is_some() && ready.release.is_some());
    let work: Signal = serde_json::from_value(read("runner_events.work")?)?;
    assert_eq!(work.kind.as_deref(), Some("work"));
    assert_eq!(work.bots.unwrap(), ["ops"]);
    Ok(())
}

#[test]
fn a_bad_frame_cannot_consume_an_undelivered_hint() -> Result<()> {
    let mut parser = Notices::default();
    parser.feed(b"event: ready\ndata: {\"seq\":7,\"release\":\"a\"}\n\n")?;
    let work = b"event: runner\nid: 8\ndata: {\"kind\":\"work\",\"bots\":[\"one\"]}\n\n";
    let mut chunk = work.to_vec();
    chunk.extend_from_slice(b"event: runner\nid: 9\ndata: broken\n\n");
    assert!(parser.feed(&chunk).is_err());
    parser.disconnect();
    assert_eq!(parser.cursor(), Some("7"));
    let resumed =
        parser.feed(b"event: ready\ndata: {\"seq\":9,\"after\":7,\"release\":\"a\"}\n\n")?;
    assert!(resumed[0].channels.is_empty());
    let replay = parser.feed(work)?;
    assert_eq!(replay.len(), 1);
    assert!(replay[0].wakes_turn("one"));
    assert!(!replay[0].wakes_turn("two"));
    assert_eq!(parser.cursor(), Some("8"));
    Ok(())
}

struct Call {
    path: String,
    headers: HeaderMap,
    body: Value,
}

#[derive(Default)]
struct Trace {
    ready: bool,
    connections: Vec<(Uri, HeaderMap)>,
    posts: Vec<Call>,
    answers: VecDeque<(u16, Value)>,
}

type Shared = Arc<Mutex<Trace>>;

async fn respond(
    State(trace): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut trace = trace.lock().unwrap();
    trace.posts.push(Call {
        path,
        headers,
        body,
    });
    let (status, reply) = trace.answers.pop_front().unwrap_or((400, json!({})));
    (StatusCode::from_u16(status).unwrap(), Json(reply)).into_response()
}

struct Fixture {
    _dir: TempDir,
    config: Config,
    trace: Shared,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(answers: Vec<(u16, Value)>) -> Result<Self> {
        let dir = tempdir()?;
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", socket.local_addr()?);
        let path = dir.path().join("runner.json");
        // The heartbeat should retain a ready Pi bot alongside uncovered
        // peers even when instruction payloads are successively halved.
        state::write(
            &path,
            &json!({"synthetic":true,"url":url,"capacity":3,
            "integrations":{"accounts":{"bot_keys":{"a":["pi"]}}}}),
        )?;
        let config = Config::open(&path)?;
        let trace = Arc::new(Mutex::new(Trace {
            answers: answers.into(),
            ..Trace::default()
        }));
        let app = Router::new()
            .route("/api/v2/{*path}", post(respond))
            .route(
                "/api/v2/runners/me/events",
                get(
                    |State(trace): State<Shared>, uri: Uri, headers: HeaderMap| async move {
                        let mut trace = trace.lock().unwrap();
                        trace.connections.push((uri, headers));
                        if trace.ready {
                            "event: ready\ndata: {\"seq\":15,\"release\":\"dev\"}\n\n"
                        } else {
                            ""
                        }
                    },
                ),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async {
                    Json(["a", "b", "c", "d"].map(|bot| {
                        json!({
                            "bot":bot, "config":{"runtime":"pi"}, "instructions":bot,
                            "mail_agent":bot=="d"
                        })
                    }))
                }),
            )
            .with_state(trace.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Ok(Self {
            _dir: dir,
            config,
            trace,
            server,
        })
    }
}

#[tokio::test]
async fn initial_and_resumed_stream_send_the_platform_and_one_media_type() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    f.trace.lock().unwrap().ready = true;
    let client = Hub::new(&f.config.url)?;
    let mut parser = Notices::default();
    for _ in 0..2 {
        let bytes = client.events(parser.cursor()).await?.bytes().await?;
        parser.feed(&bytes)?;
        parser.disconnect();
        assert_eq!(parser.cursor(), Some("15"));
    }
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.connections.len(), 2);
    let mut kind = None;
    for (i, (uri, headers)) in trace.connections.iter().enumerate() {
        assert_eq!(headers.get_all("accept").iter().count(), 1);
        assert_eq!(headers["accept"], "text/event-stream");
        assert!(!headers.contains_key("idempotency-key"));
        let pairs: Vec<_> = uri.query().unwrap().split('&').collect();
        let platform = pairs.iter().find_map(|p| p.strip_prefix("kind=")).unwrap();
        assert!(matches!(platform, "mac" | "linux" | "docker"));
        if i == 0 {
            kind = Some(platform);
            assert!(!headers.contains_key("last-event-id"));
            assert!(!pairs.iter().any(|s| s.starts_with("after=")));
        } else {
            assert_eq!(kind, Some(platform));
            assert_eq!(headers["last-event-id"], "15");
            assert!(pairs.contains(&"after=15"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn permanent_renewal_refusal_keeps_detail_and_extra_fields() -> Result<()> {
    let f = Fixture::new(vec![(
        409,
        json!({"error":{
            "code":"stale_lease", "detail":"expired", "wait":{"id":"test"}
        }}),
    )])
    .await?;
    let hub = Hub::new(&f.config.url)?;
    let err = hub
        .post("attempts/demo/renew", &json!({}), "renew:demo")
        .await
        .unwrap_err()
        .downcast::<Refusal>()?;
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "stale_lease");
    assert_eq!(err.detail, "expired");
    assert_eq!(err.fields["wait"]["id"], "test");
    assert!(err.lost() && !err.retry());
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 1);
    assert_eq!(trace.posts[0].headers["idempotency-key"], "renew:demo");
    Ok(())
}

#[tokio::test]
async fn heartbeat_halves_then_negotiates_and_retries_only_the_unanswered_claim() -> Result<()> {
    let f = Fixture::new(vec![
        (413, json!({})),
        (413, json!({})),
        (
            422,
            json!({"error":{"code":"validation","detail":"body.readiness.isolated"}}),
        ),
        (200, json!({"start_places":true})),
        // The runner immediately offers the three files shed during 413 recovery.
        (200, json!({"start_places":true})),
        (503, json!({})),
        (429, json!({})),
        (
            422,
            json!({"error":{"code":"validation","detail":"body.start_places"}}),
        ),
        (200, json!({"attempt":null})),
    ])
    .await?;
    timeout(
        Duration::from_secs(10),
        supervisor::run(f.config.clone(), true, pending()),
    )
    .await??;
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 9);
    let (beats, claims) = trace.posts.split_at(5);
    assert!(beats[4].body["readiness"].get("isolated").is_none());
    for (beat, names) in beats.iter().zip(["abcd", "ab", "a", "a", "bcd"]) {
        assert_eq!(beat.path, "runners/heartbeat");
        let agents = beat.body["agent_instructions"].as_object().unwrap();
        assert_eq!(agents.keys().cloned().collect::<Vec<_>>().concat(), names);
        assert_eq!(
            beat.body["mail_agent_instructions"],
            beats[0].body["mail_agent_instructions"]
        );
        assert_eq!(beat.body["readiness"]["bots"]["a"]["ready"], true);
        assert_eq!(beat.body["readiness"]["bots"]["b"]["ready"], false);
        assert_eq!(beat.body["readiness"]["bots"]["b"]["sign_in"], "missing");
        assert_eq!(
            beat.body["readiness"]["runtimes"]["pi"]["authenticated"],
            "missing"
        );
    }
    assert!(beats[0].body["mail_agent_instructions"]["d"].is_string());
    let mut supported = beats[2].body.clone();
    assert!(
        supported["readiness"]
            .as_object_mut()
            .unwrap()
            .remove("isolated")
            .is_some()
    );
    assert_eq!(beats[3].body, supported);
    let key = &claims[0].headers["idempotency-key"];
    assert!(uuid::Uuid::parse_str(key.to_str()?).is_ok());
    for claim in &claims[..3] {
        assert_eq!(claim.path, "jobs/claim");
        assert_eq!(claim.headers["user-agent"], "Tico-Client/0.2.1");
        assert!(claim.body["busy_lanes"].is_array());
    }
    for replay in &claims[1..3] {
        assert_eq!(&replay.headers["idempotency-key"], key);
        assert_eq!(replay.body, claims[0].body);
    }
    let mut fallback = claims[0].body.clone();
    assert!(
        fallback
            .as_object_mut()
            .unwrap()
            .remove("busy_lanes")
            .is_some()
    );
    assert_eq!(
        fallback.as_object_mut().unwrap().remove("start_places"),
        Some(json!(true))
    );
    assert_ne!(&claims[3].headers["idempotency-key"], key);
    assert_eq!(claims[3].body, fallback);
    Ok(())
}

#[tokio::test]
async fn repeated_size_rejections_clear_mail_last_and_stop_retrying() -> Result<()> {
    let f = Fixture::new(vec![(413, json!({"error":{"code":"too_large"}})); 5]).await?;
    let error = timeout(
        Duration::from_secs(10),
        supervisor::run(f.config.clone(), true, pending()),
    )
    .await?
    .unwrap_err()
    .downcast::<Refusal>()?;
    assert_eq!(error.status, 413);
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 5);
    for (post, (agents, mail)) in trace
        .posts
        .iter()
        .zip([(4, 1), (2, 1), (1, 1), (0, 1), (0, 0)])
    {
        assert_eq!(post.path, "runners/heartbeat");
        assert_eq!(
            post.body["agent_instructions"].as_object().unwrap().len(),
            agents
        );
        assert_eq!(
            post.body["mail_agent_instructions"]
                .as_object()
                .unwrap()
                .len(),
            mail
        );
        assert_eq!(post.body["readiness"], trace.posts[0].body["readiness"]);
    }
    Ok(())
}

#[tokio::test]
async fn renewal_loss_while_queued_fences_pending_output_across_restart() -> Result<()> {
    let f = Fixture::new(vec![(409, json!({"error":{"code":"stale_lease"}}))]).await?;
    let engine = Engine::new(&f.config)?;
    engine.slots.set(0);
    let (control, observed) = tokio::sync::watch::channel(Control::Run);
    let attempt = json!({"id":"queued","bot":"demo","lease_seconds":1});
    timeout(
        Duration::from_secs(5),
        engine.run(attempt, control, Arc::default(), true),
    )
    .await??;
    assert_eq!(*observed.borrow(), Control::Lost);
    assert!(!engine.store.pending("queued")?.exists());
    assert!(engine.store.done("queued")?.exists());
    drop(engine);
    Engine::new(&f.config)?.recover().await?;
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.posts.len(), 1);
    assert_eq!(trace.posts[0].path, "attempts/queued/renew");
    Ok(())
}

#[tokio::test]
async fn replay_keeps_the_accepted_prefix_and_the_legacy_body_after_reply_loss() -> Result<()> {
    let f = Fixture::new(vec![
        (200, json!({"ack_seq":1})),
        (
            422,
            json!({"error":{"code":"validation","detail":"body.events.2.payload.planned_drain"}}),
        ),
        // The hub may already have accepted this suffix. A malformed success
        // cannot advance the local cursor or release the completion.
        (200, json!({"ack_seq":"4"})),
        (200, json!({"ack_seq":4})),
        (200, json!({"accepted":true})),
    ])
    .await?;
    let store = f.config.store()?;
    state::write(
        &store.pending("drain")?,
        &json!({"outcome":"interrupted","yielded":true}),
    )?;
    let stream = Delivery::default().start(&store.0, "drain", |_| pending())?;
    let rows = vec![
        ("delta".into(), json!({"text":"before"})),
        ("tool".into(), json!({"name":"trial"})),
        ("delta".into(), json!({"text":"after"})),
        (
            "status".into(),
            json!({"yielded":true,"planned_drain":true}),
        ),
    ];
    assert_eq!(stream.append_batch(rows).await?, 4);
    stream.abort().await;
    assert!(Engine::new(&f.config)?.recover().await.is_err());
    assert_eq!(f.trace.lock().unwrap().posts.len(), 3);
    assert!(store.pending("drain")?.exists());
    for _ in 0..2 {
        Engine::new(&f.config)?.recover().await?;
    }
    let trace = f.trace.lock().unwrap();
    let calls = &trace.posts;
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0].headers["idempotency-key"], "events:drain:1:4");
    let first = calls[0].body["events"].as_array().unwrap();
    assert_eq!(first.len(), 4);
    for (i, kind) in ["delta", "tool", "delta", "status"].iter().enumerate() {
        assert_eq!(first[i]["seq"], i + 1);
        assert_eq!(first[i]["kind"], *kind);
    }
    for call in &calls[1..4] {
        assert_eq!(call.path, "attempts/drain/events");
        assert_eq!(call.headers["idempotency-key"], "events:drain:2:4");
    }
    assert_eq!(calls[1].body["events"], json!(&first[1..]));
    let mut stripped = calls[1].body.clone();
    let payload = stripped["events"][2]["payload"].as_object_mut().unwrap();
    assert_eq!(payload.remove("planned_drain"), Some(json!(true)));
    assert_eq!(calls[2].body, stripped);
    assert_eq!(calls[3].body, stripped);
    assert_eq!(calls[4].path, "attempts/drain/complete");
    assert_eq!(calls[4].headers["idempotency-key"], "complete:drain");
    assert_eq!(
        calls[4].body,
        json!({"outcome":"interrupted","yielded":true,"last_seq":4})
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_slow_first_post_counts_toward_the_next_deltas_age() -> Result<()> {
    let root = tempdir()?;
    let delivery = Delivery::default();
    let release = Arc::new(tokio::sync::Notify::new());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = delivery.start(root.path(), "slow", {
        let release = release.clone();
        move |upload: Upload| {
            let seq = upload.events.last().unwrap().seq;
            tx.send((seq, Instant::now())).unwrap();
            let release = release.clone();
            async move {
                if seq == 1 {
                    release.notified().await;
                }
                Ok(Receipt::Ack(seq))
            }
        }
    })?;
    stream.append("delta", json!({"text":"first"})).await?;
    assert_eq!(rx.recv().await.unwrap().0, 1);
    stream.append("delta", json!({"text":"next"})).await?;
    let written = Instant::now();
    advance(Duration::from_millis(300)).await;
    release.notify_one();
    let (seq, sent) = timeout(Duration::from_secs(2), rx.recv()).await?.unwrap();
    assert_eq!(seq, 2);
    let age = sent.duration_since(written);
    assert!((Duration::from_millis(999)..=Duration::from_millis(1002)).contains(&age));
    assert_eq!(stream.finish().await?, 2);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn idle_publishers_dont_widen_the_window_and_recent_uploads_expire() -> Result<()> {
    let root = tempdir()?;
    let delivery = Delivery::default();
    let mut idle = Vec::new();
    for index in 0..20 {
        let stream = delivery.start(root.path(), &format!("idle-{index}"), |_| async {
            panic!("empty stream posted")
        })?;
        assert_eq!(stream.flush().await?, 0);
        idle.push(stream);
    }
    let stream = delivery.start(root.path(), "active", |_| async { Ok(Receipt::Ack(1)) })?;
    assert_eq!(delivery.active(), 0);
    stream.append("status", json!({"state":"active"})).await?;
    assert_eq!(stream.flush().await?, 1);
    assert_eq!(delivery.window(), Duration::from_millis(50));
    advance(Duration::from_millis(900)).await;
    assert_eq!(delivery.active(), 1);
    advance(Duration::from_millis(150)).await;
    // A second empty barrier ensures that the worker has had another poll.
    assert_eq!(stream.flush().await?, 1);
    assert_eq!(delivery.active(), 0);
    assert_eq!(stream.finish().await?, 1);
    for stream in idle {
        assert_eq!(stream.finish().await?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn losing_a_lease_releases_the_blocked_writer_without_replaying_its_queue() -> Result<()> {
    let dir = tempdir()?;
    let delivery = Delivery::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let stream = delivery.start(dir.path(), "full", {
        let release = release.clone();
        move |upload| {
            tx.send(upload.key).unwrap();
            let release = release.clone();
            async move {
                release.notified().await;
                Ok(Receipt::Lost)
            }
        }
    })?;
    stream.append("status", json!({})).await?;
    assert_eq!(rx.recv().await.as_deref(), Some("events:full:1:1"));
    for seq in 2..=33 {
        assert_eq!(stream.append("delta", json!({"n":seq})).await?, seq);
    }
    {
        let blocked = stream.append("message", json!({"text":"after"}));
        tokio::pin!(blocked);
        tokio::select! {
            biased;
            _ = &mut blocked => panic!("writer bypassed a full queue"),
            _ = tokio::task::yield_now() => (),
        }
        release.notify_one();
        let err = timeout(Duration::from_secs(5), blocked).await?.unwrap_err();
        assert!(err.is::<runner_rust::delivery::LeaseLost>());
    }
    assert!(
        stream
            .finish()
            .await
            .unwrap_err()
            .is::<runner_rust::delivery::LeaseLost>()
    );
    assert_eq!(delivery.active(), 0);
    Delivery::default()
        .recover(dir.path(), |_| async { panic!("retired stream replayed") })
        .await?;
    assert!(rx.recv().await.is_none());
    Ok(())
}

#[tokio::test]
async fn a_hundred_row_ack_survives_a_refused_suffix_and_reopen() -> Result<()> {
    let dir = tempdir()?;
    let delivery = Delivery::default();
    let stream = delivery.start(dir.path(), "mixed", |_| pending())?;
    let kinds = [
        "delta",
        "tool",
        "message",
        "tokens",
        "delta",
        "diagnostic",
        "status",
        "delta",
    ];
    let rows: Vec<_> = (0..150)
        .map(|i| (kinds[i % kinds.len()].to_owned(), json!({"value":i})))
        .collect();
    assert_eq!(stream.append_batch(rows[..100].to_vec()).await?, 100);
    assert_eq!(stream.append_batch(rows[100..].to_vec()).await?, 150);
    stream.abort().await;

    let uploads = Arc::new(Mutex::new(Vec::new()));
    let captured = uploads.clone();
    let first = delivery.start(dir.path(), "mixed", move |request| {
        let receipt = if request.events[0].seq == 1 {
            Receipt::Ack(100)
        } else {
            Receipt::Refused
        };
        captured.lock().unwrap().push(request);
        std::future::ready(Ok(receipt))
    })?;
    assert!(first.finish().await.is_err());
    let captured = uploads.clone();
    let retry = Delivery::default().start(dir.path(), "mixed", move |request| {
        captured.lock().unwrap().push(request);
        std::future::ready(Ok(Receipt::Ack(150)))
    })?;
    assert_eq!(retry.finish().await?, 150);
    let calls = uploads.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].key, "events:mixed:1:100");
    assert_eq!(calls[0].events.len(), 100);
    assert_eq!(calls[1].key, "events:mixed:101:150");
    assert_eq!(calls[2].key, calls[1].key);
    assert_eq!(calls[2].events, calls[1].events);
    assert_eq!(calls[2].events.len(), 50);
    for (i, row) in calls[0].events.iter().chain(&calls[2].events).enumerate() {
        assert_eq!(row.seq, (i + 1) as u64);
        assert_eq!(row.kind, rows[i].0);
        assert_eq!(row.payload, rows[i].1);
    }
    Ok(())
}
