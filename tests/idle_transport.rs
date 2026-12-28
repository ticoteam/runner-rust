//! Exercise the full supervisor against loopback with Tokio's clock paused.
use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use hyper::body::Frame;
use runner_rust::{state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{net::TcpListener, sync::mpsc, task::yield_now, time::advance};

struct Events(mpsc::UnboundedReceiver<Bytes>);

impl hyper::body::Body for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|v| v.map(|b| Ok(Frame::data(b))))
    }
}

#[derive(Default)]
struct Seen {
    stream: Option<Events>,
    claims: usize,
    assignments: usize,
    beats: usize,
    configs: usize,
    reject_relay: bool,
    reports: Vec<Value>,
}

type Shared = Arc<Mutex<Seen>>;

async fn respond(State(shared): State<Shared>, uri: Uri, body: Bytes) -> Response {
    let mut seen = shared.lock().unwrap();
    match uri.path() {
        "/api/v2/runners/me/events" => {
            if let Some(events) = seen.stream.take() {
                return ([("content-type", "text/event-stream")], Body::new(events))
                    .into_response();
            }
            return StatusCode::NOT_FOUND.into_response();
        }
        "/api/v2/runners/assignments" => {
            seen.assignments += 1;
            return Json(json!([])).into_response();
        }
        "/api/v2/config" => seen.configs += 1,
        "/api/v2/runners/heartbeat" => {
            if seen.reject_relay {
                let offer: Value = serde_json::from_slice(&body).unwrap();
                if let Some(index) = offer["capabilities"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .position(|name| name == "relay_hints_v1")
                {
                    return (StatusCode::UNPROCESSABLE_ENTITY,Json(json!({"error":{
                        "code":"validation","detail":format!("body.capabilities.{index}: unknown")
                    }}))).into_response();
                }
            }
            seen.beats += 1;
        }
        "/api/v2/jobs/claim" => {
            seen.claims += 1;
            return Json(json!({"attempt":null})).into_response();
        }
        "/api/v2/runners/idle-load" => {
            seen.reports.push(serde_json::from_slice(&body).unwrap());
            if seen.reports.len() == 1 {
                return StatusCode::NOT_FOUND.into_response();
            }
        }
        "/api/v2/runners/desired" => (),
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    Json(json!({})).into_response()
}

// Keep the test runnable during loopback I/O so the paused clock advances
// only at explicitly selected points. Allow replies back to the supervisor.
async fn until(shared: &Shared, predicate: impl Fn(&Seen) -> bool) {
    for _ in 0..100_000 {
        if predicate(&shared.lock().unwrap()) {
            for _ in 0..100 {
                yield_now().await;
            }
            return;
        }
        yield_now().await;
    }
    let s = shared.lock().unwrap();
    panic!(
        "stalled at {} claims, {} beats, {} syncs, {} reports",
        s.claims,
        s.beats,
        s.assignments,
        s.reports.len()
    );
}

async fn fixture(shared: Shared, input: Value, exercise: impl AsyncFnOnce(Config)) -> Result<()> {
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", socket.local_addr()?);
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    let contents = json!({
        "url":url, "synthetic":true, "capacity":1,
        "integrations":{"idle_load":input}
    });
    std::fs::write(&path, contents.to_string())?;
    let config = Config::open(&path)?;
    let app = Router::new().fallback(respond).with_state(shared);
    let hub = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let run = supervisor::run(config.clone(), false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    let result = tokio::select! {
        done = &mut run => panic!("supervisor stopped during fixture: {done:?}"),
        _ = exercise(config) => {
            stop.send(()).unwrap();
            run.await
        }
    };
    hub.abort();
    result
}

#[tokio::test(start_paused = true)]
async fn hourly_even_when_empty_or_refused() -> Result<()> {
    let shared = Shared::default();
    let input = json!({
        "ps":"50 1024 01:00 /mock/Warm (Worker)\n110 8192 00:59 young\n90 123 01:00 agy",
        "docker":"mock-db\t2%\t2GiB / 4GiB"
    });
    fixture(shared.clone(), input, async |mut config| {
        until(&shared, |s| s.claims > 0).await;
        advance(Duration::from_secs(59)).await;
        until(&shared, |s| s.claims > 1).await;
        assert!(shared.lock().unwrap().reports.is_empty());
        advance(Duration::from_millis(1002)).await;
        until(&shared, |s| s.reports.len() == 1).await;
        {
            let seen = shared.lock().unwrap();
            let report = &seen.reports[0];
            assert_eq!(report["busy"], json!([]));
            let at = report["sampled_at"].as_str().unwrap();
            assert_eq!(
                chrono::DateTime::parse_from_rfc3339(at)
                    .unwrap()
                    .offset()
                    .local_minus_utc(),
                0
            );
        }
        config.integrations["idle_load"]["HEALTH_BUSY_CPU"] = json!(" 45 ");
        config.integrations["idle_load"]["ps"] = json!(concat!(
            "45.46 1024 10:42 WarmWorker\n2.0 8192 04:00 WarmWorker\n",
            "95 8192 01:00 young\n50 1024 01:00 agy\n90 1024 05:00 new"
        ));
        config.save().unwrap();
        advance(Duration::from_secs(3599)).await;
        until(&shared, |s| s.claims > 2).await;
        assert_eq!(shared.lock().unwrap().reports.len(), 1);
        advance(Duration::from_secs(1)).await;
        until(&shared, |s| s.reports.len() == 2).await;
        assert_eq!(
            shared.lock().unwrap().reports[1]["busy"],
            json!([
                {"name":"process:WarmWorker","cpu":45.5,"mb":8.0},
                {"name":"container:mock-db","cpu":2.0,"mb":2048.0}
            ])
        );
        config.integrations = json!({});
        config.save().unwrap();
        advance(Duration::from_secs(3600)).await;
        until(&shared, |s| s.reports.len() == 3).await;
        assert_eq!(shared.lock().unwrap().reports[2]["busy"], json!([]));
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn ready_slows_empty_claims_and_hints_wake_only_the_requested_reads() -> Result<()> {
    let shared = Shared::default();
    let (send, stream) = mpsc::unbounded_channel();
    shared.lock().unwrap().stream = Some(Events(stream));
    fixture(shared.clone(), Value::Null, async |_| {
        until(&shared, |s| s.claims == 1 && s.stream.is_none()).await;
        advance(Duration::from_millis(300)).await;
        until(&shared, |_| true).await;
        assert_eq!(shared.lock().unwrap().claims, 1);
        advance(Duration::from_millis(202)).await;
        until(&shared, |s| s.claims == 2).await;
        send.send(Bytes::from_static(b"event: ready\ndata: {\"seq\":8}\n\n"))
            .unwrap();
        until(&shared, |s| s.beats >= 2 && s.claims == 3).await;
        let syncs = shared.lock().unwrap().assignments;
        for (delay, count) in [(2002, 4), (4002, 5), (8002, 6)] {
            advance(Duration::from_millis(delay)).await;
            until(&shared, |s| s.claims == count).await;
        }
        advance(Duration::from_secs(5)).await;
        until(&shared, |_| true).await;
        assert_eq!(shared.lock().unwrap().claims, 6);
        send.send(Bytes::from_static(
            b"event: runner\nid: 9\ndata: {\"kind\":\"work\"}\n\n",
        ))
        .unwrap();
        until(&shared, |s| s.claims == 7).await;
        let beats = shared.lock().unwrap().beats;
        send.send(Bytes::from_static(
            b"event: runner\nid: 10\ndata: {\"kind\":\"capacity\"}\n\n",
        ))
        .unwrap();
        until(&shared, |s| s.beats > beats).await;
        assert_eq!(shared.lock().unwrap().assignments, syncs);
        send.send(Bytes::from_static(
            b"event: runner\nid: 11\ndata: {\"kind\":\"assignments\"}\n\n",
        ))
        .unwrap();
        until(&shared, |s| s.assignments > syncs).await;
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn relay_read_clock_follows_the_accepted_list_and_config_wake() -> Result<()> {
    for rejected in [false, true] {
        let shared = Shared::default();
        let (send, stream) = mpsc::unbounded_channel();
        {
            let mut seen = shared.lock().unwrap();
            seen.stream = Some(Events(stream));
            seen.reject_relay = rejected;
        }
        fixture(shared.clone(), Value::Null, async |_| {
            until(&shared, |s| s.claims == 1 && s.stream.is_none()).await;
            send.send(Bytes::from_static(b"event: ready\ndata: {\"seq\":1}\n\n"))
                .unwrap();
            until(&shared, |s| s.beats >= 2 && s.configs == 2).await;
            let force = Bytes::from_static(b"event: runner\ndata: {\"kind\":\"capacity\"}\n\n");
            for elapsed in [40, 21] {
                advance(Duration::from_secs(elapsed)).await;
                let count = shared.lock().unwrap().beats;
                send.send(force.clone()).unwrap();
                until(&shared, |s| s.beats > count).await;
            }
            let reads = 2 + usize::from(rejected);
            assert_eq!(shared.lock().unwrap().configs, reads);
            send.send(Bytes::from_static(
                b"event: runner\ndata: {\"kind\":\"config\"}\n\n",
            ))
            .unwrap();
            until(&shared, |s| s.configs == reads + 1).await;
        })
        .await?;
    }
    Ok(())
}
