//! Verify the assignment query and the heartbeat that wakes an idle worker.
use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use runner_rust::{jobs::Jobs, state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::mpsc, task::yield_now};

#[derive(Default)]
struct Lab {
    events: Option<mpsc::UnboundedReceiver<Bytes>>,
    enabled: bool,
    offers: Option<Value>,
    queries: usize,
    beats: Vec<Value>,
    claims: usize,
}

type Shared = Arc<Mutex<Lab>>;

async fn hub(State(shared): State<Shared>, uri: Uri, body: Bytes) -> Response {
    let mut lab = shared.lock().unwrap();
    let reply = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(rx) = lab.events.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let frames = stream::unfold(rx, |mut rx| async move {
                let bytes = rx.recv().await?;
                Some((Ok::<_, Infallible>(bytes), rx))
            });
            return (
                [("content-type", "text/event-stream")],
                Body::from_stream(frames),
            )
                .into_response();
        }
        "/api/v2/runners/desired" => json!({"features":{"burst_preparation":lab.enabled}}),
        "/api/v2/runners/assignments" if uri.query() == Some("burst=true") => {
            lab.queries += 1;
            let Some(rows) = &lab.offers else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            rows.clone()
        }
        "/api/v2/runners/assignments" if uri.query().is_none() => {
            json!([{"bot":"primary","config":{"runtime":"pi"}}])
        }
        "/api/v2/runners/heartbeat" => {
            lab.beats.push(serde_json::from_slice(&body).unwrap());
            json!({})
        }
        "/api/v2/jobs/claim" => {
            lab.claims += 1;
            json!({"attempt":null})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(reply).into_response()
}

// Keep a runnable future so the paused clock cannot jump to the next poll
// while the test waits for a loopback response or a local Git subprocess.
async fn until(shared: &Shared, ready: impl Fn(&Lab) -> bool) {
    let start = Instant::now();
    while !ready(&shared.lock().unwrap()) {
        assert!(start.elapsed() < Duration::from_secs(15), "fixture stalled");
        yield_now().await;
    }
}

#[tokio::test]
async fn borrowed_ticket_wakes_idle_claim_and_never_replaces_a_primary() -> Result<()> {
    let root = tempfile::tempdir()?;
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", socket.local_addr()?);
    let path = root.path().join("runner.json");
    fs::write(&path, json!({"url":url,"synthetic":true}).to_string())?;
    let config = Config::open(&path)?;
    let store = config.store()?;
    let jobs = Jobs::new(&store.0)?;
    let repo = "fixtures/guest";
    let source = json!({"repo":repo,"files":{"AGENT.md":"synthetic instructions"}});
    let head = jobs.worktree("seed", &source).await?["revision"].clone();
    let base = store.0.join("jobs/workspace/repos/fixtures__guest");
    let (tx, rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Lab {
        events: Some(rx),
        ..Default::default()
    }));
    let app = Router::new().fallback(hub).with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    tokio::time::pause();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let run = supervisor::run(config, false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    let sync = Bytes::from_static(b"event: runner\ndata: {\"kind\":\"assignments\"}\n\n");
    let capacity = Bytes::from_static(b"event: runner\ndata: {\"kind\":\"capacity\"}\n\n");
    let exercise = async {
        until(&shared, |s| s.claims == 1 && s.events.is_none()).await;
        {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.queries, 0);
            lab.enabled = true;
            lab.offers = Some(json!([]));
        }
        tx.send(capacity.clone()).unwrap();
        until(&shared, |s| s.claims == 2).await;
        {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.queries, 1);
            let make = |bot, ticket| {
                json!({"bot":bot,"repository":repo,"burst_preparation":ticket,
                    "config":{"runtime":"codex"},"burst_guest":true})
            };
            let mut drift = make("drift", "drift");
            drift["manifest"] = json!({"runtime":"pi"});
            let mut wrong = make("other", "mismatch");
            wrong["config"]["repo"] = json!("fixtures/other");
            lab.offers = Some(json!([
                make("primary", "shadow"),
                make("guest", "first"),
                make("guest", "duplicate"),
                drift,
                wrong
            ]));
        }
        // A sync hint alone cannot wake a poll. This claim needs the ticket.
        tx.send(sync.clone()).unwrap();
        until(&shared, |s| s.claims == 3).await;
        {
            let lab = shared.lock().unwrap();
            let beat = lab.beats.last().unwrap();
            let caps = beat["capabilities"].as_array().unwrap();
            assert!(caps.iter().any(|c| c == "burst_preparation_v1"));
            assert!(!caps.iter().any(|c| c == "burst_lease_v1"));
            let bots = &beat["readiness"]["bots"];
            assert_eq!(bots["primary"]["runtime"], "pi");
            assert_eq!(bots["guest"]["repository_revision"], head);
            assert_eq!(bots["guest"]["burst_preparation"], "first");
            assert_eq!(bots["drift"]["configuration_valid"], false);
            for bot in ["primary", "drift", "other"] {
                assert!(bots[bot].get("burst_preparation").is_none());
            }
        }
        fs::write(base.join("local"), "keep me").unwrap();
        tx.send(capacity.clone()).unwrap();
        until(&shared, |s| s.beats.len() == 4).await;
        {
            let mut lab = shared.lock().unwrap();
            let guest = &lab.beats[3]["readiness"]["bots"]["guest"];
            assert_eq!(guest["repository_present"], true);
            assert!(guest.get("burst_preparation").is_none());
            assert_eq!(lab.queries, 2);
            lab.offers = None;
        }
        tx.send(sync.clone()).unwrap();
        until(&shared, |s| s.beats.len() == 5).await;
        {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.queries, 3);
            assert!(lab.beats[4]["readiness"]["bots"].get("guest").is_none());
            lab.offers = Some(json!({"error":"unexpected response"}));
        }
        tx.send(sync).unwrap();
        until(&shared, |s| s.beats.len() == 6).await;
        {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.claims, 3);
            assert!(lab.beats[5]["readiness"]["bots"].get("guest").is_none());
            lab.enabled = false;
        }
        tx.send(capacity).unwrap();
        until(&shared, |s| s.claims == 4).await;
        assert_eq!(shared.lock().unwrap().queries, 4);
    };
    tokio::select! {
        result = &mut run => panic!("supervisor exited early {result:?}"),
        _ = exercise => stop.send(()).unwrap(),
    }
    run.await?;
    server.abort();
    assert_eq!(fs::read_to_string(base.join("local"))?, "keep me");
    Ok(())
}
