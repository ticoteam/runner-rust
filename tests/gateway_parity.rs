use anyhow::{Result, ensure};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use futures_util::stream;
use runner_rust::hub::Hub;
use runner_rust::integrations::{Integrations, Lease};
use serde_json::json;
use std::time::Duration;
use tempfile::{TempDir, tempdir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::time::{Instant, advance, pause, resume, sleep, timeout};

const WAIT: Duration = Duration::from_secs(20);
const MIB: usize = 1024 * 1024;
const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
/// The body budget belongs to the process, so one test uses it at a time.
static BUDGET: Mutex<()> = Mutex::const_new(());

struct Call {
    path: String,
    headers: HeaderMap,
    body: Bytes,
    answer: oneshot::Sender<Response>,
}

async fn receive(State(calls): State<mpsc::UnboundedSender<Call>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (answer, reply) = oneshot::channel();
    let _ = calls.send(Call {
        path: parts.uri.to_string(),
        headers: parts.headers,
        body,
        answer,
    });
    reply
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

struct Fixture {
    services: Integrations,
    calls: mpsc::UnboundedReceiver<Call>,
    _root: TempDir,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempdir()?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let (sender, calls) = mpsc::unbounded_channel();
        let app = Router::new().fallback(receive).with_state(sender);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            services: Integrations::new(hub, root.path())?,
            calls,
            _root: root,
        })
    }

    async fn turn(&self, id: &str) -> Result<Lease> {
        let config = json!({"synthetic_integrations":{"gateway":true,"tools":["calendar"]}});
        self.services.start_turn(id, &config).await
    }

    async fn next(&mut self) -> Result<Call> {
        Ok(timeout(WAIT, self.calls.recv()).await?.unwrap())
    }

    async fn answer(&mut self, response: impl IntoResponse) -> Result<Call> {
        let mut call = self.next().await?;
        let (unused, _) = oneshot::channel();
        let answer = std::mem::replace(&mut call.answer, unused);
        ensure!(answer.send(response.into_response()).is_ok(), "caller left");
        Ok(call)
    }
}

async fn connect(lease: &Lease) -> Result<TcpStream> {
    let url = &lease.environment()["TICOAI_GATEWAY_URL"];
    let address = url
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix("/gateway"))
        .unwrap();
    Ok(TcpStream::connect(address).await?)
}

fn head(lease: &Lease, extra: &str) -> String {
    let token = &lease.environment()["TICOAI_GATEWAY_KEY"];
    format!(
        "POST /gateway/chat/completions HTTP/1.1\r\nHost: fixture\r\n\
         Authorization: Bearer {token}\r\n{extra}\r\n"
    )
}

/// Send bytes in one write and leave the socket open for the answer.
async fn send(lease: &Lease, request: &str) -> Result<TcpStream> {
    let mut socket = connect(lease).await?;
    timeout(WAIT, socket.write_all(request.as_bytes())).await??;
    Ok(socket)
}

async fn post(lease: &Lease, body: &str) -> Result<TcpStream> {
    let request = head(lease, &format!("Content-Length: {}\r\n", body.len()));
    send(lease, &(request + body)).await
}

async fn finish(mut socket: TcpStream) -> Result<String> {
    let mut bytes = Vec::new();
    timeout(WAIT, socket.read_to_end(&mut bytes)).await??;
    Ok(String::from_utf8(bytes)?)
}

/// The interim response proves that the relay reserved room for this body.
async fn hold(lease: &Lease, bytes: usize) -> Result<TcpStream> {
    let extra = format!("Content-Length: {bytes}\r\nExpect: 100-continue\r\n");
    let mut socket = send(lease, &head(lease, &extra)).await?;
    let mut interim = [0; CONTINUE.len()];
    timeout(WAIT, socket.read_exact(&mut interim)).await??;
    assert_eq!(interim, CONTINUE);
    Ok(socket)
}

/// Let pending loopback I/O reach its timers before the clock moves.
async fn settle() {
    sleep(Duration::from_millis(100)).await;
}

async fn jump(seconds: u64) {
    pause();
    advance(Duration::from_secs(seconds)).await;
    resume();
    settle().await;
}

#[tokio::test]
async fn retry_after_tracks_the_latest_answer_without_a_second_dispatch() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("retry").await?;
    assert!(turn.limit_reset().is_none());
    for (status, value, expected) in [
        (429, "42", Some(42)),
        (429, "3600", Some(3600)),
        (429, "0", Some(1)),
        (429, "604800", Some(604_800)),
        (429, "604801", None),
        (429, "99999999999999999999", None),
        (429, "tomorrow", None),
        (429, "42", Some(42)),
        (503, "42", None),
        (429, "42", Some(42)),
        (200, "42", None),
    ] {
        let before = Utc::now().timestamp();
        let caller = post(&turn, "{}").await?;
        let status = StatusCode::from_u16(status)?;
        fixture
            .answer((status, [("retry-after", value)], "limited"))
            .await?;
        let reply = finish(caller).await?;
        assert!(reply.starts_with(&format!("HTTP/1.1 {}", status.as_u16())));
        assert!(reply.contains(&format!("retry-after: {value}\r\n")));
        assert!(reply.contains("limited"));
        let reset = turn.limit_reset().map(|at| at.timestamp());
        assert_eq!(reset.is_some(), expected.is_some(), "{status} {value}");
        if let (Some(reset), Some(seconds)) = (reset, expected) {
            let latest = Utc::now().timestamp() + seconds + 1;
            assert!((before + seconds..=latest).contains(&reset));
        }
        assert!(fixture.calls.try_recv().is_err());
    }
    Ok(())
}

#[tokio::test]
async fn limits_and_deadlines_do_not_reset_for_a_fallback() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let fixture = Fixture::new().await?;
    let day = Duration::from_secs(24 * 60 * 60);
    let before = Instant::now();
    let turn = fixture.turn("deadline").await?;
    let ordinary = before + Duration::from_secs(3600);
    assert_eq!(turn.limit(ordinary), ordinary);
    let primary = turn.limit(before + day * 2);
    assert!(primary < before + day);
    assert!(primary >= before + day - Duration::from_secs(90));
    assert_eq!(turn.limit(before + day * 3), primary);
    sleep(Duration::from_millis(5)).await;
    let fallback = fixture.turn("fallback").await?;
    assert!(fallback.limit(before + day * 2) > primary);
    assert_eq!(fallback.limit(primary), primary);
    let plain = fixture.services.start_turn("plain", &json!({})).await?;
    assert_eq!(plain.limit(before + day * 2), before + day * 2);
    assert!(plain.limit_reset().is_none());
    Ok(())
}

#[tokio::test]
async fn request_bytes_pass_unchanged_and_connection_headers_stay_local() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("bytes").await?;
    let env = turn.environment();
    assert_ne!(env["TICOAI_GATEWAY_KEY"], env["SYNTHETIC_RELAY_TOKEN"]);
    assert!(env.values().all(|v| !v.contains("synthetic-runner")));
    // Whitespace and invalid JSON prove that the relay does not rewrite it.
    let body = format!("{{ \"pad\" : \"{}\" ", "x".repeat(2 * MIB));
    let extra = format!(
        "Content-Length: {}\r\nX-Kept: yes\r\nX-Tico-Bot: forged\r\nTE: trailers\r\n\
         User-Agent: fixture-harness\r\nProxy-Authorization: fixture\r\n",
        body.len()
    );
    let caller = send(&turn, &(head(&turn, &extra) + &body)).await?;
    let reply = Response::builder()
        .status(201)
        .header("content-type", "text/event-stream")
        .header("x-fixture", "one")
        .header("x-fixture", "two")
        .header("keep-alive", "timeout=9")
        .body(Body::from("data: done\n\n"))?;
    let seen = fixture.answer(reply).await?;
    assert_eq!(seen.path, "/api/v2/chat/completions");
    assert_eq!(seen.body, body);
    assert_eq!(seen.headers["authorization"], "Bearer synthetic-runner");
    assert_eq!(seen.headers["user-agent"], "Tico-Client/0.2.1");
    assert_eq!(seen.headers["x-kept"], "yes");
    for name in ["x-tico-bot", "te", "proxy-authorization"] {
        assert!(!seen.headers.contains_key(name), "{name}");
    }
    let reply = finish(caller).await?;
    assert!(reply.starts_with("HTTP/1.1 201 "));
    assert!(reply.contains("content-type: text/event-stream\r\n"));
    assert!(reply.contains("x-fixture: one\r\n") && reply.contains("x-fixture: two\r\n"));
    assert!(!reply.contains("timeout=9"));
    assert!(reply.contains("data: done\n\n"));
    Ok(())
}

#[tokio::test]
async fn refused_requests_never_reach_the_hub() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("refused").await?;
    let env = turn.environment();
    let key = env["TICOAI_GATEWAY_KEY"].as_str();
    let other = env["SYNTHETIC_RELAY_TOKEN"].as_str();
    let route = "/gateway/chat/completions";
    let small = "Content-Length: 0\r\n";
    let large = format!("Content-Length: {}\r\n", 32 * MIB + 1);
    for (method, path, token, extra, status) in [
        ("POST", route, "", small, 401),
        ("POST", route, "wrong", small, 401),
        ("POST", route, &key[..key.len() - 1], small, 401),
        ("POST", route, other, small, 401),
        ("POST", "/chat/completions", key, small, 404),
        ("POST", "/gateway/../key", key, small, 404),
        ("POST", "/gateway/%2E%2e/key", key, small, 404),
        ("POST", "/gatewayx/chat/completions", key, small, 404),
        ("POST", "/gateway/decisions", key, small, 404),
        ("POST", "/gateway/chat/completions?x=1", key, small, 404),
        ("GET", route, key, small, 405),
        ("POST", route, key, "Transfer-Encoding: chunked\r\n", 411),
        ("POST", route, key, "Content-Length: many\r\n", 400),
        ("POST", route, key, large.as_str(), 413),
    ] {
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: fixture\r\n\
             Authorization: Bearer {token}\r\n{extra}\r\n"
        );
        let reply = finish(send(&turn, &request).await?).await?;
        let expected = format!("HTTP/1.1 {status} ");
        assert!(reply.starts_with(&expected), "{method} {path}: {reply}");
        assert!(!reply.contains("synthetic-runner"));
    }
    // Fill the head limit exactly so no unread bytes can reset the socket.
    let mut request = head(&turn, "");
    request.truncate(request.len() - 2);
    request.push_str("X-Pad: ");
    request.push_str(&"x".repeat(64 * 1024 - request.len()));
    let reply = finish(send(&turn, &request).await?).await?;
    assert!(reply.starts_with("HTTP/1.1 431 "), "{reply}");
    assert!(fixture.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn redirects_and_upstream_failures_are_not_followed_or_repeated() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("redirect").await?;
    let caller = post(&turn, "{}").await?;
    let location = [("location", "/api/v2/elsewhere")];
    fixture
        .answer((StatusCode::TEMPORARY_REDIRECT, location))
        .await?;
    let reply = finish(caller).await?;
    assert!(reply.starts_with("HTTP/1.1 502 "));
    assert!(!reply.to_lowercase().contains("location"));
    let caller = post(&turn, "{}").await?;
    fixture
        .answer((StatusCode::SERVICE_UNAVAILABLE, "busy"))
        .await?;
    assert!(finish(caller).await?.starts_with("HTTP/1.1 503 "));
    assert!(fixture.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn slow_heads_may_finish_and_stalled_ones_expire() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("head").await?;
    let request = head(&turn, "Content-Length: 2\r\n") + "{}";
    let (first, rest) = request.split_at(request.len() - 3);
    let mut slow = send(&turn, first).await?;
    settle().await;
    jump(20).await;
    slow.write_all(rest.as_bytes()).await?;
    assert_eq!(fixture.answer("done").await?.body, "{}");
    assert!(finish(slow).await?.starts_with("HTTP/1.1 200 "));

    let stalled = send(&turn, first).await?;
    settle().await;
    jump(31).await;
    assert!(finish(stalled).await?.is_empty());
    assert!(fixture.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn bodies_have_separate_idle_and_total_deadlines() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("body").await?;
    let silent = hold(&turn, 2).await?;
    jump(31).await;
    assert!(finish(silent).await?.is_empty());

    let mut trickle = hold(&turn, 100).await?;
    for _ in 0..4 {
        jump(25).await;
        trickle.write_all(b"x").await?;
        settle().await;
    }
    jump(21).await;
    assert!(finish(trickle).await?.starts_with("HTTP/1.1 408 "));

    let short = hold(&turn, 100).await?;
    drop(short);
    settle().await;
    assert!(fixture.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn quiet_models_survive_and_streams_arrive_incrementally() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("quiet").await?;
    let mut caller = post(&turn, "{}").await?;
    let call = fixture.next().await?;
    settle().await;
    jump(180).await;
    let (events, pending) = mpsc::unbounded_channel::<Bytes>();
    let pieces = stream::unfold(pending, |mut pending| async move {
        let piece = pending.recv().await?;
        Some((Ok::<_, std::io::Error>(piece), pending))
    });
    let response = Body::from_stream(pieces).into_response();
    assert!(call.answer.send(response).is_ok());
    events.send("data: first\n\n".into())?;
    let mut received = Vec::new();
    while !received.ends_with(b"data: first\n\n\r\n") {
        assert_ne!(timeout(WAIT, caller.read_buf(&mut received)).await??, 0);
    }
    jump(180).await;
    events.send("data: last\n\n".into())?;
    drop(events);
    let rest = finish(caller).await?;
    assert!(rest.contains("data: last\n\n") && rest.ends_with("0\r\n\r\n"));

    let caller = post(&turn, "{}").await?;
    let mut waiting = fixture.next().await?;
    drop(turn);
    timeout(WAIT, waiting.answer.closed()).await?;
    drop(caller);
    Ok(())
}

/// Offer an endless answer until the caller's unread socket blocks the hub.
async fn blocked(fixture: &mut Fixture, turn: &Lease) -> Result<(TcpStream, mpsc::Sender<Bytes>)> {
    let caller = post(turn, "{}").await?;
    let (pieces, pending) = mpsc::channel::<Bytes>(1);
    let body = Body::from_stream(stream::unfold(pending, |mut pending| async move {
        let piece = pending.recv().await?;
        Some((Ok::<_, std::io::Error>(piece), pending))
    }));
    fixture.answer(body.into_response()).await?;
    let piece = Bytes::from(vec![b'x'; MIB]);
    for _ in 0..256 {
        let offered = timeout(Duration::from_secs(1), pieces.send(piece.clone())).await;
        let Ok(sent) = offered else {
            return Ok((caller, pieces));
        };
        sent?;
    }
    anyhow::bail!("the relay buffered an unread answer")
}

#[tokio::test]
async fn unread_answers_allow_bursts_but_do_not_wait_forever() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("reader").await?;
    let (caller, pieces) = blocked(&mut fixture, &turn).await?;
    jump(120).await;
    assert!(!pieces.is_closed());
    drop(pieces);
    let whole = finish(caller).await?;
    assert!(whole.starts_with("HTTP/1.1 200 ") && whole.ends_with("0\r\n\r\n"));

    let (caller, pieces) = blocked(&mut fixture, &turn).await?;
    jump(601).await;
    timeout(WAIT, pieces.closed()).await?;
    drop(caller);
    Ok(())
}

#[tokio::test]
async fn one_turn_serves_sixty_four_calls_without_blocking_another() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turn = fixture.turn("busy").await?;
    let other = fixture.turn("other").await?;
    let mut callers = Vec::new();
    for _ in 0..64 {
        callers.push(hold(&turn, 2).await?);
    }
    let extra = post(&turn, "{}").await?;
    assert!(finish(extra).await?.starts_with("HTTP/1.1 503 "));
    assert!(fixture.calls.try_recv().is_err());
    let neighbor = post(&other, "{}").await?;
    fixture.answer("other").await?;
    assert!(finish(neighbor).await?.contains("other"));

    let mut first = callers.pop().unwrap();
    first.write_all(b"{}").await?;
    fixture.answer("first").await?;
    assert!(finish(first).await?.contains("first"));
    settle().await;
    let next = post(&turn, "{}").await?;
    fixture.answer("next").await?;
    assert!(finish(next).await?.contains("next"));
    Ok(())
}

#[tokio::test]
async fn gateway_and_tool_bodies_share_room_until_upstream_answers() -> Result<()> {
    let _alone = BUDGET.lock().await;
    let mut fixture = Fixture::new().await?;
    let turns = [fixture.turn("one").await?, fixture.turn("two").await?];
    let mut held = Vec::new();
    for index in 0..8 {
        held.push(hold(&turns[index % 2], 32 * MIB).await?);
    }
    let env = turns[0].environment();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let tool = client
        .post(format!("{}/tools/calendar", env["SYNTHETIC_RELAY_URL"]))
        .bearer_auth(&env["SYNTHETIC_RELAY_TOKEN"])
        .json(&json!({}));
    let started = Instant::now();
    let gateway = async { finish(post(&turns[1], "{}").await?).await };
    let (gateway, tool) = tokio::join!(gateway, tool.send());
    assert!(gateway?.starts_with("HTTP/1.1 503 "));
    assert_eq!(tool?.status(), 503);
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert!(fixture.calls.try_recv().is_err());

    // A waiting call proceeds when an abandoned body returns its room.
    let waiting = post(&turns[0], "{}").await?;
    settle().await;
    assert!(fixture.calls.try_recv().is_err());
    drop(held.pop());
    fixture.answer("admitted").await?;
    assert!(finish(waiting).await?.contains("admitted"));
    held.clear();

    // A full body returns its room once headers arrive, before the stream ends.
    let mut full = hold(&turns[0], 32 * MIB).await?;
    let bytes = vec![b' '; 32 * MIB];
    timeout(WAIT, full.write_all(&bytes)).await??;
    let open = Body::from_stream(stream::pending::<std::io::Result<Bytes>>());
    assert_eq!(fixture.answer(open).await?.body.len(), 32 * MIB);
    let mut start = [0; 13];
    timeout(WAIT, full.read_exact(&mut start)).await??;
    assert_eq!(&start, b"HTTP/1.1 200 ");
    for index in 0..8 {
        held.push(hold(&turns[index % 2], 32 * MIB).await?);
    }
    Ok(())
}
