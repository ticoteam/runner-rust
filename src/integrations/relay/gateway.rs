//! The model gateway for one synthetic turn. It has its own listener and token
//! because its budgets are much larger than those of the other fixture routes.
//! The destination always comes from `Hub`, so it can only be a loopback port.
use crate::hub::Hub;
use anyhow::{Context as _, Result, bail};
use axum::Json;
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, Sleep, sleep, timeout};
use uuid::Uuid;

const ROUTE: &str = "/gateway/chat/completions";
const CALLS: usize = 64;
const HEAD_BYTES: usize = 64 * 1024;
const BODY_BYTES: usize = 32 * 1024 * 1024;
/// Quiet time allowed while receiving a head or between pieces of a body.
const IDLE: Duration = Duration::from_secs(30);
/// Total time for a body, including one that keeps trickling in.
const BODY_TIME: Duration = Duration::from_secs(120);
/// Time a caller can leave a blocked answer unread.
const STALL: Duration = Duration::from_secs(600);
const ROOM_WAIT: Duration = Duration::from_secs(5);
/// A rotated key stays valid for a day. Leave 90 seconds for the last call.
const LIFETIME: Duration = Duration::from_secs(24 * 60 * 60 - 90);
const LONGEST_RETRY: i64 = 7 * 24 * 60 * 60;

/// KiB of request bodies held by every gateway and tool relay in the process.
static ROOM: Semaphore = Semaphore::const_new(256 * 1024);

/// Reserve space before reading a body. Keep the permit until it is sent.
pub(super) async fn reserve(bytes: usize) -> Option<SemaphorePermit<'static>> {
    let kib = u32::try_from(bytes.div_ceil(1024)).ok()?;
    timeout(ROOM_WAIT, ROOM.acquire_many(kib)).await.ok()?.ok()
}

struct Shared {
    client: reqwest::Client,
    target: reqwest::Url,
    identity: HeaderValue,
    bearer: String,
    closed: AtomicBool,
    /// Epoch seconds from the latest answer, or zero without a usable limit.
    retry_at: AtomicI64,
}

pub(super) struct Gateway {
    pub(super) url: String,
    pub(super) token: String,
    deadline: Instant,
    shared: Arc<Shared>,
    server: JoinHandle<()>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.server.abort();
    }
}

impl Gateway {
    pub(super) async fn start(hub: &Hub, age: Duration) -> Result<Self> {
        // Hub validates the endpoint and supplies the fixture identity. Its
        // client is unsuitable here since a model can think for over 10 seconds.
        let template = hub.request("chat/completions", None)?.build()?;
        let identity = template.headers().get(header::AUTHORIZATION);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Tico-Client/0.2.1")
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        let token = format!("fixture-gateway-{}", Uuid::new_v4());
        let shared = Arc::new(Shared {
            client,
            target: template.url().clone(),
            identity: identity.context("fixture identity missing")?.clone(),
            bearer: format!("Bearer {token}"),
            closed: AtomicBool::new(false),
            retry_at: AtomicI64::new(0),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        Ok(Self {
            url: format!("http://{}/gateway", listener.local_addr()?),
            token,
            deadline: Instant::now() + LIFETIME.saturating_sub(age),
            server: tokio::spawn(serve(listener, shared.clone())),
            shared,
        })
    }

    pub(super) fn limit(&self, requested: Instant) -> Instant {
        requested.min(self.deadline)
    }

    /// A reset which has already passed is reported as one second from now.
    pub(super) fn limit_reset(&self) -> Option<DateTime<Utc>> {
        let at = self.shared.retry_at.load(Ordering::Acquire);
        if at == 0 {
            return None;
        }
        DateTime::from_timestamp(at.max(Utc::now().timestamp() + 1), 0)
    }
}

/// Dropping this future drops the task set and every socket it owns.
async fn serve(listener: TcpListener, shared: Arc<Shared>) {
    let slots = Arc::new(Semaphore::new(CALLS));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < CALLS * 2 => {
                let Ok((socket, _)) = accepted else {
                    sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let slot = slots.clone().try_acquire_owned().ok();
                let admitted = slot.is_some();
                let shared = shared.clone();
                connections.spawn(async move {
                    let service = service_fn(move |request| {
                        call(shared.clone(), admitted, request)
                    });
                    let _ = http1::Builder::new()
                        .keep_alive(false)
                        .max_buf_size(HEAD_BYTES)
                        .timer(TokioTimer::new())
                        .header_read_timeout(IDLE)
                        .serve_connection(TokioIo::new(Paced::new(socket)), service)
                        .await;
                    drop(slot);
                });
            }
        }
    }
}

fn refuse(status: StatusCode, message: &str) -> Response<Body> {
    let body = json!({"error":{"message":message, "type":"tico_relay"}});
    (status, Json(body)).into_response()
}

/// Visit every byte so timing does not depend on the matching prefix.
fn same(given: &[u8], expected: &[u8]) -> bool {
    let differences = given
        .iter()
        .zip(expected)
        .fold(0u8, |all, (a, b)| all | (a ^ b));
    given.len() == expected.len() && differences == 0
}

/// Headers which describe one connection, in either direction.
fn drop_hop_headers(headers: &mut HeaderMap) {
    for name in [
        "connection",
        "content-length",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

// An error closes the caller's socket without inventing an HTTP response.
async fn call(
    shared: Arc<Shared>,
    admitted: bool,
    request: Request<Incoming>,
) -> Result<Response<Body>> {
    let (parts, body) = request.into_parts();
    let mut headers = parts.headers;
    let refusal = |status, message| Ok(refuse(status, message));
    if !admitted {
        return refusal(StatusCode::SERVICE_UNAVAILABLE, "too many calls at once");
    }
    let given = headers
        .get(header::AUTHORIZATION)
        .map(HeaderValue::as_bytes);
    if !same(given.unwrap_or_default(), shared.bearer.as_bytes()) {
        return refusal(StatusCode::UNAUTHORIZED, "this token opens no turn here");
    }
    if parts.uri.path() != ROUTE || parts.uri.query().is_some() {
        return refusal(StatusCode::NOT_FOUND, "only model calls are relayed");
    }
    if parts.method != Method::POST {
        return refusal(StatusCode::METHOD_NOT_ALLOWED, "use POST for model calls");
    }
    if headers.contains_key(header::TRANSFER_ENCODING) {
        return refusal(StatusCode::LENGTH_REQUIRED, "Content-Length is required");
    }
    let length = match headers.get(header::CONTENT_LENGTH) {
        None => Some(0),
        Some(value) => value.to_str().ok().and_then(|n| n.parse::<usize>().ok()),
    };
    let Some(length) = length else {
        return refusal(StatusCode::BAD_REQUEST, "invalid Content-Length");
    };
    if length > BODY_BYTES {
        return refusal(StatusCode::PAYLOAD_TOO_LARGE, "request body is too large");
    }
    let Some(room) = reserve(length).await else {
        return refusal(StatusCode::SERVICE_UNAVAILABLE, "relay memory is in use");
    };
    let Ok(body) = timeout(BODY_TIME, collect(Body::new(body))).await else {
        return refusal(StatusCode::REQUEST_TIMEOUT, "request body took too long");
    };
    let body = body?;
    if shared.closed.load(Ordering::Acquire) {
        bail!("turn ended");
    }

    drop_hop_headers(&mut headers);
    for name in [header::HOST, header::EXPECT, header::USER_AGENT] {
        headers.remove(name);
    }
    // A turn cannot choose the identity recorded by the gateway.
    headers.remove(HeaderName::from_static("x-tico-bot"));
    headers.insert(header::AUTHORIZATION, shared.identity.clone());
    // One dispatch per call. The harness decides whether to try again.
    let sent = shared
        .client
        .post(shared.target.clone())
        .headers(headers)
        .body(body)
        .send()
        .await;
    drop(room);
    let Ok(mut upstream) = sent else {
        return refusal(StatusCode::BAD_GATEWAY, "the gateway did not answer");
    };
    let status = upstream.status();
    let reset = retry_at(status, upstream.headers(), Utc::now());
    shared.retry_at.store(reset, Ordering::Release);
    if status.is_redirection() || status.is_informational() {
        return refusal(StatusCode::BAD_GATEWAY, "the gateway tried to redirect");
    }
    let mut headers = std::mem::take(upstream.headers_mut());
    drop_hop_headers(&mut headers);
    let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

async fn collect(body: Body) -> Result<Vec<u8>> {
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(piece) = timeout(IDLE, stream.next()).await? {
        bytes.extend_from_slice(&piece?);
    }
    Ok(bytes)
}

fn retry_at(status: StatusCode, headers: &HeaderMap, now: DateTime<Utc>) -> i64 {
    if status != StatusCode::TOO_MANY_REQUESTS {
        return 0;
    }
    headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.trim().parse::<i64>().ok())
        .filter(|seconds| (0..=LONGEST_RETRY).contains(seconds))
        .map_or(0, |seconds| {
            // Round up. Resuming a fraction early would hit the limit again.
            (now.timestamp_millis() + 999) / 1000 + seconds.max(1)
        })
}

/// A socket whose blocked writes expire. Any accepted byte renews the wait.
struct Paced {
    socket: TcpStream,
    blocked: Option<Pin<Box<Sleep>>>,
}

impl Paced {
    fn new(socket: TcpStream) -> Self {
        Self {
            socket,
            blocked: None,
        }
    }
}

impl AsyncRead for Paced {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_read(cx, buf)
    }
}

impl AsyncWrite for Paced {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Poll::Ready(written) = Pin::new(&mut this.socket).poll_write(cx, bytes) {
            this.blocked = None;
            return Poll::Ready(written);
        }
        let expiry = this.blocked.get_or_insert_with(|| Box::pin(sleep(STALL)));
        ready!(expiry.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(cx)
    }
}
