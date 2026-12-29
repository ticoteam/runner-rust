mod gateway;

use super::{Integrations, access::Access, browser::Browser};
use crate::hub::segment;
use anyhow::{Result, bail, ensure};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequest, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use chrono::{DateTime, Utc};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Notify, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, timeout};
use uuid::Uuid;

const CALLS: usize = 8;
const BODY_BYTES: usize = 1_000_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const STREAM_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(65);

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    bot: Option<String>,
    browser: bool,
    model: Option<String>,
    generation: u64,
    gateway: bool,
    // A fixture can age a credential but can never extend its lifetime.
    gateway_age_seconds: u64,
    screen: bool,
    tools: Vec<String>,
    voice: Option<String>,
    #[serde(rename = "files")]
    _files: bool,
}

struct Turn {
    integrations: Integrations,
    id: String,
    options: Options,
    bearer: String,
    stopped: AtomicBool,
    display: Option<u16>,
    page: Browser,
    voice: Arc<Notify>,
}

#[derive(Default)]
pub struct Lease {
    env: BTreeMap<String, String>,
    server: Option<JoinHandle<()>>,
    turn: Option<Arc<Turn>>,
    gateway: Option<gateway::Gateway>,
}

impl Lease {
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// Keep a run inside the lifetime of this lease's gateway key. Carry the
    /// result into the next harness so a fallback cannot extend it.
    pub fn limit(&self, requested: Instant) -> Instant {
        match &self.gateway {
            Some(gateway) => gateway.limit(requested),
            None => requested,
        }
    }

    /// The reset from the latest gateway answer. Read it before dropping the lease.
    pub fn limit_reset(&self) -> Option<DateTime<Utc>> {
        self.gateway.as_ref()?.limit_reset()
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.take() {
            turn.stopped.store(true, Ordering::Release);
            turn.voice.notify_waiters();
            let mut state = turn.integrations.0.state.lock().unwrap();
            if let Some(n) = turn.display {
                state.screen.release_display(n);
            }
            if let Some(call) = &turn.options.voice {
                state.voice.remove(&(turn.id.clone(), call.clone()));
            }
        }
        if let Some(server) = self.server.take() {
            server.abort();
        }
    }
}

impl Integrations {
    pub async fn start_turn(&self, aid: &str, config: &Value) -> Result<Lease> {
        segment(aid)?;
        let mut lease = Lease::default();
        let Some(options) = config
            .get("synthetic_integrations")
            .filter(|v| !v.is_null())
        else {
            return Ok(lease);
        };
        let options: Options = serde_json::from_value(options.clone())?;
        if let Some(bot) = &options.bot {
            segment(bot)?;
        }
        ensure!(
            matches!(options.model.as_deref(), None | Some("claude" | "codex")),
            "unknown model"
        );
        for tool in &options.tools {
            segment(tool)?;
            ensure!(
                tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "bad tool id"
            );
        }
        if let Some(call) = &options.voice {
            segment(call)?;
        }
        if !options.browser
            && !options.gateway
            && !options.screen
            && options.tools.is_empty()
            && options.voice.is_none()
            && options.model.is_none()
        {
            return Ok(lease);
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}", listener.local_addr()?);
        if let Some(tools) = config["tools"].as_array() {
            let declarations: Vec<_> = tools
                .iter()
                .filter(|tool| {
                    options
                        .tools
                        .iter()
                        .any(|name| tool["service"].as_str() == Some(name.as_str()))
                })
                .cloned()
                .collect();
            // Only explicit synthetic tool grants get a route. Never inspect
            // the parent environment for values named in a declaration.
            let granted = declarations
                .iter()
                .filter_map(|entry| entry["env"].as_str().map(str::to_owned))
                .collect();
            let transports =
                super::mcp::transports(config["runtime"].as_str().unwrap_or("codex"), config);
            let plan = super::mcp::plan(&declarations, &granted, transports, &url)?;
            if !plan.servers.is_empty() {
                lease.env.insert(
                    "SYNTHETIC_MCP_SERVERS".into(),
                    serde_json::to_string(&plan.servers)?,
                );
            }
        }
        // Finish fallible work before reserving a display or call slot.
        if options.gateway {
            let gateway = gateway::Gateway::start(
                &self.0.hub,
                Duration::from_secs(options.gateway_age_seconds),
            )
            .await?;
            lease
                .env
                .insert("TICOAI_GATEWAY_URL".into(), gateway.url.clone());
            lease
                .env
                .insert("TICOAI_GATEWAY_KEY".into(), gateway.token.clone());
            lease.gateway = Some(gateway);
        }
        let wake = Arc::new(Notify::new());
        let display = {
            let mut state = self.0.state.lock().unwrap();
            if let Some(call) = &options.voice {
                ensure!(
                    !state.voice.contains_key(&(aid.into(), call.clone())),
                    "call in use"
                );
            }
            let display = if options.screen {
                match state.screen.reserve_display(options.bot.clone()) {
                    Ok(n) => Some(n),
                    Err(e) if e.is::<super::screen::NoDisplay>() => None,
                    Err(e) => return Err(e),
                }
            } else {
                None
            };
            if let Some(call) = &options.voice {
                state
                    .voice
                    .insert((aid.into(), call.clone()), Arc::downgrade(&wake));
            }
            display
        };
        // These opaque values exist only within the synthetic turn. The
        // upstream identity and any caller-supplied headers stay off this wire.
        let token = format!("fixture-{}", Uuid::new_v4());
        lease
            .env
            .insert("SYNTHETIC_RELAY_TOKEN".into(), token.clone());
        lease.env.insert("SYNTHETIC_RELAY_URL".into(), url.clone());
        if let Some(n) = display {
            lease
                .env
                .insert("SYNTHETIC_DISPLAY".into(), format!(":{n}"));
        }
        for tool in &options.tools {
            lease.env.insert(
                format!("TICO_TOOL_{}_URL", tool.to_uppercase()),
                format!("{url}/tools/{tool}"),
            );
        }
        let turn = Arc::new(Turn {
            integrations: self.clone(),
            id: aid.into(),
            options,
            bearer: format!("Bearer {token}"),
            stopped: AtomicBool::new(false),
            display,
            page: Browser::default(),
            voice: wake,
        });
        lease.turn = Some(turn.clone());
        let app = Router::new()
            .route("/{*path}", post(handle))
            .layer(DefaultBodyLimit::max(BODY_BYTES))
            .with_state(turn);
        lease.server = Some(tokio::spawn(serve(listener, app)));
        Ok(lease)
    }
}

// Own every connection task. Dropping the listener alone leaves accepted
// sockets alive, including ones blocked writing a response to a slow reader.
async fn serve(listener: TcpListener, app: Router) {
    let slots = Arc::new(Semaphore::new(CALLS));
    let busy = Router::new().fallback(|| async { StatusCode::TOO_MANY_REQUESTS });
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < CALLS * 2 => {
                let Ok((socket, _)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let slot = slots.clone().try_acquire_owned().ok();
                let router = if slot.is_some() { &app } else { &busy };
                let service = TowerToHyperService::new(router.clone());
                connections.spawn(async move {
                    // One call per socket. Its slot covers header and body reads,
                    // grant negotiation and every write, including the final flush.
                    let connection = http1::Builder::new()
                        .keep_alive(false)
                        .timer(TokioTimer::new())
                        .header_read_timeout(REQUEST_TIMEOUT)
                        .serve_connection(TokioIo::new(socket), service);
                    let _ = timeout(CONNECTION_TIMEOUT, connection).await;
                    drop(slot);
                });
            }
        }
    }
}

async fn handle(State(turn): State<Arc<Turn>>, request: Request) -> Response {
    let headers = request.headers();
    if turn.stopped.load(Ordering::Acquire)
        || headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(turn.bearer.as_str())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let uri = request.uri().clone();
    let path = uri.path();
    if uri.query().is_some()
        && !(uri.query() == Some("beta=true") && path.starts_with("/v1/messages"))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // Tool bodies share the gateway's process budget until the hub answers.
    let _room = if path.starts_with("/tools/") || path == "/chat/completions" {
        let declared = headers
            .get("content-length")
            .and_then(|value| value.to_str().ok()?.parse().ok())
            .unwrap_or(BODY_BYTES);
        let Some(room) = gateway::reserve(declared.min(BODY_BYTES)).await else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        Some(room)
    } else {
        None
    };
    let body = match timeout(REQUEST_TIMEOUT, Json::<Value>::from_request(request, &())).await {
        Ok(Ok(Json(body))) => body,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    if turn.stopped.load(Ordering::Acquire) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match turn.route(path, body, uri.query().is_some()).await {
        Ok(response) if !turn.stopped.load(Ordering::Acquire) => response,
        _ => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error":"unavailable"})),
        )
            .into_response(),
    }
}

impl Turn {
    async fn route(&self, path: &str, body: Value, beta: bool) -> Result<Response> {
        let options = &self.options;
        let hub = &self.integrations.0.hub;
        let result = match path {
            "/browser" if options.browser => self.browser(&body).await?,
            "/screen" if options.screen => {
                let id = body["session_id"].as_str().unwrap_or_default();
                let input = match body["verb"].as_str() {
                    Some("view") => false,
                    Some("input") => true,
                    _ => bail!("unknown screen command"),
                };
                let Some(display) = self.display else {
                    bail!("screen unavailable")
                };
                self.integrations.screen_session(id, display, input)?;
                if input {
                    ensure!(
                        options.browser
                            && matches!(
                                body["action"]["verb"].as_str(),
                                Some(
                                    "read"
                                        | "click"
                                        | "fill"
                                        | "type"
                                        | "press"
                                        | "scroll"
                                        | "input_click"
                                        | "input_key"
                                        | "input_type"
                                        | "input_scroll"
                                )
                            ),
                        "screen input unavailable"
                    );
                    self.browser(&body["action"]).await?
                } else {
                    json!({"display":format!(":{display}"),"available":true})
                }
            }
            "/voice/inputs" if options.voice.is_some() => {
                let phase = body["phase"].as_str().unwrap_or("busy");
                ensure!(
                    matches!(phase, "busy" | "restart" | "ready" | "idle"),
                    "invalid phase"
                );
                if body["wait"] == true {
                    let notified = self.voice.notified();
                    tokio::pin!(notified);
                    // Register before rechecking `stopped` so a concurrent Lease
                    // drop cannot slip between the check and the await.
                    if !notified.as_mut().enable() && !self.stopped.load(Ordering::Acquire) {
                        let _ = tokio::time::timeout(Duration::from_secs(3), notified).await;
                    }
                }
                ensure!(!self.stopped.load(Ordering::Acquire), "closed");
                let key = format!("voice-input:{}", Uuid::new_v4());
                let response = hub
                    .request(
                        &format!("attempts/{}/inputs", self.id),
                        Some((&json!({}), &key)),
                    )?
                    .query(&[("voice", phase)])
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await?;
                ensure!(response.status().is_success(), "voice unavailable");
                let mut payload: Value = response.json().await?;
                payload["call_voice"].take()
            }
            "/chat/completions" if options.gateway => {
                return self.stream("chat/completions", body, false, None).await;
            }
            "/v1/messages" | "/v1/messages/count_tokens"
                if options.model.as_deref() == Some("claude") =>
            {
                return self.model(path, body, beta).await;
            }
            "/backend-api/codex/responses" | "/backend-api/codex/responses/compact"
                if options.model.as_deref() == Some("codex") =>
            {
                return self.model(path, body, false).await;
            }
            _ => {
                let Some(tool) = path.strip_prefix("/tools/") else {
                    bail!("unknown endpoint")
                };
                ensure!(
                    options.tools.iter().any(|name| name == tool),
                    "tool unavailable"
                );
                return self
                    .stream(&format!("tool-proxy/{tool}"), body, false, None)
                    .await;
            }
        };
        Ok(Json(result).into_response())
    }

    async fn stream(
        &self,
        path: &str,
        body: Value,
        beta: bool,
        mut access: Option<Access>,
    ) -> Result<Response> {
        ensure!(!self.stopped.load(Ordering::Acquire), "closed");
        let key = format!("relay:{}:{}", self.id, Uuid::new_v4());
        let mut request = self.integrations.0.hub.request(path, Some((&body, &key)))?;
        if beta {
            request = request.query(&[("beta", "true")]);
        }
        let send = async { Ok(request.timeout(STREAM_TIMEOUT).send().await?) };
        let response = match access.as_mut() {
            Some(permit) => permit.during(send).await?,
            None => send.await?,
        };
        ensure!(!response.status().is_redirection(), "redirect refused");
        let mut builder = Response::builder().status(response.status());
        if let Some(content_type) = response.headers().get("content-type") {
            builder = builder.header("content-type", content_type);
        }
        let body = if let Some(permit) = access {
            Body::from_stream(futures_util::stream::try_unfold(
                (response, permit),
                |(mut response, mut permit)| async move {
                    let chunk = permit.during(async { Ok(response.chunk().await?) }).await?;
                    Ok::<_, anyhow::Error>(chunk.map(|data| (data, (response, permit))))
                },
            ))
        } else {
            Body::from_stream(response.bytes_stream())
        };
        Ok(builder.body(body)?)
    }

    async fn model(&self, path: &str, body: Value, beta: bool) -> Result<Response> {
        let mut permit = self.integrations.model_access()?;
        let grant = permit
            .during(self.integrations.0.hub.post(
                "runners/me/browser-exit/tunnels",
                &json!({
                    "kind":"model","attempt_id":self.id,"generation":self.options.generation,
                }),
                "",
            ))
            .await?;
        let tunnel = segment(grant["tunnel_id"].as_str().unwrap_or_default())?;
        self.stream(
            &format!("runners/me/browser-exit/tunnels/{tunnel}{path}"),
            body,
            beta,
            Some(permit),
        )
        .await
    }

    async fn browser(&self, body: &Value) -> Result<Value> {
        let bot = self.options.bot.as_deref().unwrap_or(&self.id);
        self.page.command(&self.integrations, bot, body).await
    }
}
