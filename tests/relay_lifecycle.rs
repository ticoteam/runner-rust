use anyhow::Result;
use axum::body::{Body, Bytes};
use axum::extract::{OriginalUri, State};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use hyper::body::Frame;
use reqwest::{Client, RequestBuilder};
use runner_rust::hub::Hub;
use runner_rust::integrations::{Integrations, Lease};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{advance, pause, resume, timeout};

const WAIT: Duration = Duration::from_secs(3);
const FIRST: &[u8] = b"data: start\n\n";
const LAST: &[u8] = b"data: end\n\n";

// The test can release the last event or observe the hub's response being
// dropped. Neither operation depends on a sleep or a particular socket buffer.
struct Events {
    first: bool,
    release: Option<oneshot::Receiver<()>>,
}

impl hyper::body::Body for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let data = if self.first {
            self.first = false;
            FIRST
        } else {
            let Some(rx) = &mut self.release else {
                return Poll::Ready(None);
            };
            let _ = ready!(Pin::new(rx).poll(cx));
            self.release = None;
            LAST
        };
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(data)))))
    }
}

type Pending = oneshot::Sender<()>;
type Calls = mpsc::UnboundedReceiver<Pending>;

async fn reply(
    State(calls): State<mpsc::UnboundedSender<Pending>>,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<Value>,
) -> Response {
    let (tx, rx) = oneshot::channel();
    if uri.path().ends_with("/tunnels") {
        if body["attempt_id"] == "grant" {
            calls.send(tx).unwrap();
            let _ = rx.await;
        }
        return Json(json!({"tunnel_id":"fixture"})).into_response();
    }
    calls.send(tx).unwrap();
    let events = Events {
        first: true,
        release: Some(rx),
    };
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::new(events))
        .unwrap()
}

async fn fixture(root: &Path) -> Result<(Integrations, Client, Calls)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let (calls, pending) = mpsc::unbounded_channel();
    let app = Router::new().fallback(reply).with_state(calls);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok((Integrations::new(hub, root)?, client, pending))
}

async fn start(services: &Integrations, id: &str) -> Result<Lease> {
    let model = if id == "codex" { "codex" } else { "claude" };
    let config = json!({"synthetic_integrations":{
        "gateway":true, "tools":["calendar"], "model":model
    }});
    services.start_turn(id, &config).await
}

fn request(client: &Client, lease: &Lease, path: &str) -> RequestBuilder {
    let env = lease.environment();
    client
        .post(format!("{}/{path}", env["SYNTHETIC_RELAY_URL"]))
        .bearer_auth(&env["SYNTHETIC_RELAY_TOKEN"])
        .json(&json!({}))
}

async fn open(request: RequestBuilder, calls: &mut Calls) -> Result<(reqwest::Response, Pending)> {
    let mut response = timeout(WAIT, request.send()).await??.error_for_status()?;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut first = Vec::new();
    while first.len() < FIRST.len() {
        first.extend_from_slice(&timeout(WAIT, response.chunk()).await??.unwrap());
    }
    assert_eq!(first, FIRST);
    Ok((response, timeout(WAIT, calls.recv()).await?.unwrap()))
}

async fn interrupted(mut response: reqwest::Response, mut release: Pending) -> Result<()> {
    assert!(timeout(WAIT, response.chunk()).await?.is_err());
    timeout(WAIT, release.closed()).await?;
    Ok(())
}

#[tokio::test]
async fn lease_drop_cuts_open_streams_without_disturbing_a_neighbor() -> Result<()> {
    let root = tempdir()?;
    let (services, client, mut calls) = fixture(root.path()).await?;
    let turn = start(&services, "turn").await?;
    let codex = start(&services, "codex").await?;
    let mut streams = Vec::new();
    for path in ["chat/completions", "tools/calendar", "v1/messages"] {
        streams.push(open(request(&client, &turn, path), &mut calls).await?);
    }
    let other = request(&client, &codex, "backend-api/codex/responses");
    let (active, finish) = open(other, &mut calls).await?;
    drop(turn);
    for (response, release) in streams {
        interrupted(response, release).await?;
    }
    finish.send(()).unwrap();
    assert_eq!(timeout(WAIT, active.bytes()).await??.as_ref(), LAST);
    let next = request(&client, &codex, "backend-api/codex/responses/compact");
    let (response, release) = open(next, &mut calls).await?;
    drop(codex);
    interrupted(response, release).await
}

#[tokio::test]
async fn lease_drop_cancels_a_pending_grant_before_dispatch() -> Result<()> {
    let root = tempdir()?;
    let (services, client, mut calls) = fixture(root.path()).await?;
    let turn = start(&services, "grant").await?;
    let grant = request(&client, &turn, "v1/messages/count_tokens");
    let response = tokio::spawn(grant.send());
    let mut release = timeout(WAIT, calls.recv()).await?.unwrap();
    drop(turn);
    timeout(WAIT, release.closed()).await?;
    assert!(timeout(WAIT, response).await??.is_err());
    assert!(calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn stream_slots_are_per_turn_and_return_on_completion_or_disconnect() -> Result<()> {
    let root = tempdir()?;
    let (services, client, mut calls) = fixture(root.path()).await?;
    let turn = start(&services, "full").await?;
    let gateway = || request(&client, &turn, "chat/completions");
    let mut streams = Vec::new();
    for _ in 0..8 {
        streams.push(open(gateway(), &mut calls).await?);
    }
    let extra = request(&client, &turn, "v1/messages");
    assert_eq!(timeout(WAIT, extra.send()).await??.status(), 429);
    assert!(calls.try_recv().is_err());

    let other = start(&services, "neighbor").await?;
    let tool = request(&client, &other, "tools/calendar");
    let (response, release) = open(tool, &mut calls).await?;
    drop(other);
    interrupted(response, release).await?;

    let (response, release) = streams.pop().unwrap();
    release.send(()).unwrap();
    assert_eq!(timeout(WAIT, response.bytes()).await??.as_ref(), LAST);
    let (abandoned, mut release) = open(gateway(), &mut calls).await?;
    drop(abandoned);
    timeout(WAIT, release.closed()).await?;
    streams.push(open(gateway(), &mut calls).await?);
    drop(turn);
    for (response, release) in streams {
        interrupted(response, release).await?;
    }
    Ok(())
}

#[tokio::test]
async fn stalled_headers_and_request_and_response_bodies_time_out() -> Result<()> {
    let root = tempdir()?;
    let (services, client, mut calls) = fixture(root.path()).await?;
    let turn = start(&services, "slow").await?;
    let env = turn.environment();
    let addr = env["SYNTHETIC_RELAY_URL"].strip_prefix("http://").unwrap();
    let mut incomplete = TcpStream::connect(addr).await?;
    incomplete.write_all(b"POST /chat/").await?;
    let mut socket = TcpStream::connect(addr).await?;
    let headers = format!(
        "POST /chat/completions HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n",
        env["SYNTHETIC_RELAY_TOKEN"]
    );
    socket.write_all(headers.as_bytes()).await?;
    let mut ready = [0; 25];
    timeout(WAIT, socket.read_exact(&mut ready)).await??;
    assert_eq!(&ready, b"HTTP/1.1 100 Continue\r\n\r\n");
    pause();
    advance(Duration::from_secs(11)).await;
    resume();
    let mut partial = Vec::new();
    timeout(WAIT, incomplete.read_to_end(&mut partial)).await??;
    assert!(partial.is_empty());
    let mut reply = String::new();
    timeout(WAIT, socket.read_to_string(&mut reply)).await??;
    assert!(reply.starts_with("HTTP/1.1 408 "));
    assert!(calls.try_recv().is_err());

    let gateway = request(&client, &turn, "chat/completions");
    let (response, release) = open(gateway, &mut calls).await?;
    pause();
    advance(Duration::from_secs(31)).await;
    resume();
    interrupted(response, release).await
}
