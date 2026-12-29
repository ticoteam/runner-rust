//! A managed runner, a synthetic hub and a single in-memory pixel.
use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::stream;
use runner_rust::{state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::mpsc, task::yield_now, time::advance};

#[derive(Default)]
struct Lab {
    stream: Option<mpsc::UnboundedReceiver<String>>,
    supported: bool,
    reject_screen: bool,
    beats: Vec<Value>,
    sessions: usize,
    opened: Vec<String>,
    listed: bool,
    pixels: usize,
    closed: usize,
}

type Shared = Arc<Mutex<Lab>>;

async fn hub(State(shared): State<Shared>, uri: Uri, body: Bytes) -> Response {
    let mut lab = shared.lock().unwrap();
    let data = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(rx) = lab.stream.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let events = stream::unfold(rx, |mut rx| async move {
                Some((Ok::<_, Infallible>(rx.recv().await?), rx))
            });
            return (
                [("content-type", "text/event-stream")],
                Body::from_stream(events),
            )
                .into_response();
        }
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/runners/desired" => json!({"features":{"screen_v1":lab.supported}}),
        "/api/v2/runners/heartbeat" => {
            let beat: Value = serde_json::from_slice(&body).unwrap();
            let reject = lab.reject_screen && beat["readiness"].get("screen").is_some();
            lab.beats.push(beat);
            if reject {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"detail":"body.readiness.screen: extra"})),
                )
                    .into_response();
            }
            json!({})
        }
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runners/me/screen/sessions" => {
            lab.sessions += 1;
            if lab.sessions == 1 {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if !lab.listed {
                return Json(json!({"sessions":[]})).into_response();
            }
            json!({"sessions":[
                {"session_id":"view_only","control":"true","url":"https://unused.invalid"},
                {"session_id":"view_only","control":true},
                {"session_id":"bad.id"},
                {"session_id":"bad/path"},
                {"session_id":"unknown","display":":121"},
                {"session_id":"invalid","display":"socket"}
            ]})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

async fn view(
    State(shared): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    shared.lock().unwrap().opened.push(id);
    assert_eq!(headers["authorization"], "Bearer synthetic-runner");
    ws.on_upgrade(move |socket| exchange(shared, socket))
}

async fn read(socket: &mut WebSocket) -> Bytes {
    let Some(Ok(Message::Binary(data))) = socket.recv().await else {
        panic!("expected fixture bytes");
    };
    data
}

async fn exchange(shared: Shared, mut socket: WebSocket) {
    let version = read(&mut socket).await;
    assert_eq!(&version[..], b"RFB 003.008\n");
    socket.send(Message::Binary(version)).await.unwrap();
    assert_eq!(&read(&mut socket).await[..], &[1, 1]);
    socket.send(Message::Binary(vec![1].into())).await.unwrap();
    assert_eq!(&read(&mut socket).await[..], &[0; 4]);
    socket.send(Message::Binary(vec![1].into())).await.unwrap();
    let init = read(&mut socket).await;
    assert_eq!(&init[..4], &[5, 160, 3, 132]);
    assert_eq!(&init[24..], b"Test");
    socket
        .send(Message::Binary(vec![3, 0, 0, 0, 0, 0, 0, 1, 0, 1].into()))
        .await
        .unwrap();
    let data = read(&mut socket).await;
    assert_eq!(&data[..4], &[0, 0, 0, 1]);
    assert_eq!(&data[16..], &[72, 130, 35, 0]);
    shared.lock().unwrap().pixels += 1;
    assert!(matches!(
        socket.recv().await,
        None | Some(Err(_) | Ok(Message::Close(_)))
    ));
    shared.lock().unwrap().closed += 1;
}

// Leave the paused runtime runnable while loopback messages are in transit.
async fn until(shared: &Shared, ready: impl Fn(&Lab) -> bool) {
    let start = Instant::now();
    while !ready(&shared.lock().unwrap()) {
        assert!(start.elapsed() < Duration::from_secs(10), "screen stalled");
        yield_now().await;
    }
}

fn offered(beat: &Value) -> bool {
    beat["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .any(|name| name == "screen_v1")
}

#[tokio::test(start_paused = true)]
async fn managed_screen_requires_consent_and_closes_on_disable() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let (send, rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Lab {
        listed: true,
        stream: Some(rx),
        supported: true,
        ..Lab::default()
    }));
    let app = Router::new()
        .route("/api/v2/runners/me/screen/{id}/ws", get(view))
        .fallback(hub)
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    let configure = |enabled: bool, fixture: bool| {
        let body = json!({"synthetic":true,"url":url,"screen":enabled,
            "integrations":{"screen_fixture":fixture}});
        std::fs::write(&path, body.to_string()).unwrap();
    };
    configure(true, false);
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let run = supervisor::run(Config::open(&path)?, false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    let hint = |kind: &str| {
        let data = json!({"kind":kind});
        send.send(format!("event: runner\ndata: {data}\n\n"))
            .unwrap();
    };
    let exercise = async {
        until(&shared, |s| !s.beats.is_empty() && s.stream.is_none()).await;
        shared.lock().unwrap().supported = false;
        configure(true, true);
        hint("capacity");
        until(&shared, |s| s.beats.len() >= 2).await;
        {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.sessions, 0);
            for beat in &lab.beats {
                assert!(!offered(beat));
                assert!(beat["readiness"].get("screen").is_none());
            }
            lab.supported = true;
        }
        hint("capacity");
        until(&shared, |s| s.beats.len() >= 3).await;
        {
            let lab = shared.lock().unwrap();
            let beat = lab.beats.last().unwrap();
            if !cfg!(target_os = "linux") {
                assert!(!offered(beat));
                assert_eq!(beat["readiness"]["screen"]["available"], false);
                return;
            }
            assert!(offered(beat));
            assert_eq!(
                beat["readiness"]["screen"],
                json!({"available":true,"width":1440,"height":900})
            );
        }
        until(&shared, |s| s.sessions == 1).await;
        hint("screen_open");
        until(&shared, |s| s.pixels == 1).await;
        advance(Duration::from_secs(10)).await;
        until(&shared, |s| s.sessions >= 3).await;
        {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.closed, 0);
            lab.listed = false;
        }
        hint("screen_open");
        until(&shared, |s| s.closed == 1).await;
        shared.lock().unwrap().listed = true;
        hint("screen_open");
        until(&shared, |s| s.pixels == 2).await;
        configure(false, true);
        hint("capacity");
        until(&shared, |s| s.closed == 2 && s.beats.len() >= 4).await;
        let (before, sessions) = {
            let mut lab = shared.lock().unwrap();
            assert_eq!(lab.opened, ["view_only", "view_only"]);
            let last = lab.beats.last().unwrap();
            assert!(!offered(last));
            assert!(last["readiness"].get("screen").is_none());
            lab.reject_screen = true;
            (lab.beats.len(), lab.sessions)
        };
        configure(true, true);
        hint("capacity");
        until(&shared, |s| s.beats.len() >= before + 2).await;
        let lab = shared.lock().unwrap();
        assert!(offered(&lab.beats[before]));
        let retry = &lab.beats[before + 1];
        assert!(!offered(retry));
        assert!(retry["readiness"].get("screen").is_none());
        assert_eq!(lab.sessions, sessions);
    };
    let result = tokio::select! {
        done = &mut run => panic!("early supervisor exit: {done:?}"),
        _ = exercise => {
            stop.send(()).unwrap();
            run.await
        }
    };
    server.abort();
    result
}
