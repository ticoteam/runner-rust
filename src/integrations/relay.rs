use super::{Integrations, session::Browser};
use crate::hub::segment;
use anyhow::{Result, bail, ensure};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use uuid::Uuid;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    bot: Option<String>,
    browser: bool,
    model: Option<String>,
    generation: u64,
    gateway: bool,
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
    page: Mutex<Browser>,
    voice: Arc<Notify>,
    concurrency: Semaphore,
}

#[derive(Default)]
pub struct Lease {
    env: BTreeMap<String, String>,
    server: Option<JoinHandle<()>>,
    turn: Option<Arc<Turn>>,
}

impl Lease {
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.env
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.take() {
            turn.stopped.store(true, Ordering::Release);
            turn.voice.notify_waiters();
            let mut state = turn.integrations.0.state.lock().unwrap();
            if let Some(n) = turn.display {
                state.displays.remove(&n);
                state.sessions.retain(|_, s| s.display != n);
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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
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
            let plan = super::mcp::plan(&declarations, &granted, &["http"], &url)?;
            if !plan.servers.is_empty() {
                lease.env.insert(
                    "SYNTHETIC_MCP_SERVERS".into(),
                    serde_json::to_string(&plan.servers)?,
                );
            }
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
                ensure!(state.screen, "screen disabled");
                let n = (99..=199)
                    .find(|n| !state.displays.contains(n))
                    .ok_or_else(|| anyhow::anyhow!("display capacity"))?;
                state.displays.insert(n);
                Some(n)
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
        if options.gateway {
            lease.env.insert("TICOAI_GATEWAY_URL".into(), url.clone());
            lease.env.insert("TICOAI_GATEWAY_KEY".into(), token.clone());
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
            page: Mutex::default(),
            voice: wake,
            concurrency: Semaphore::new(8),
        });
        lease.turn = Some(turn.clone());
        let app = Router::new()
            .route("/{*path}", post(handle))
            .layer(DefaultBodyLimit::max(1_000_000))
            .with_state(turn);
        lease.server = Some(tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        }));
        Ok(lease)
    }
}

async fn handle(
    State(turn): State<Arc<Turn>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if turn.stopped.load(Ordering::Acquire)
        || headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(turn.bearer.as_str())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(_permit) = turn.concurrency.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let path = uri.path();
    if uri.query().is_some()
        && !(uri.query() == Some("beta=true") && path.starts_with("/v1/messages"))
    {
        return StatusCode::BAD_REQUEST.into_response();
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
                let display = self.display.unwrap();
                self.integrations.screen_session(id, display, input)?;
                if input {
                    self.page.lock().unwrap().command(&body["action"])?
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
                    let _ =
                        tokio::time::timeout(Duration::from_secs(3), self.voice.notified()).await;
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
                return self.stream("chat/completions", body, false).await;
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
                    .stream(&format!("tool-proxy/{tool}"), body, false)
                    .await;
            }
        };
        Ok(Json(result).into_response())
    }

    async fn stream(&self, path: &str, body: Value, beta: bool) -> Result<Response> {
        ensure!(!self.stopped.load(Ordering::Acquire), "closed");
        let key = format!("relay:{}:{}", self.id, Uuid::new_v4());
        let mut request = self.integrations.0.hub.request(path, Some((&body, &key)))?;
        if beta {
            request = request.query(&[("beta", "true")]);
        }
        let response = request.timeout(Duration::from_secs(30)).send().await?;
        ensure!(!response.status().is_redirection(), "redirect refused");
        let mut builder = Response::builder().status(response.status());
        if let Some(content_type) = response.headers().get("content-type") {
            builder = builder.header("content-type", content_type);
        }
        Ok(builder.body(Body::from_stream(response.bytes_stream()))?)
    }

    async fn model(&self, path: &str, body: Value, beta: bool) -> Result<Response> {
        ensure!(
            self.integrations.0.state.lock().unwrap().model != Some(false),
            "model exit disabled"
        );
        let grant = self
            .integrations
            .0
            .hub
            .post(
                "runners/me/browser-exit/tunnels",
                &json!({
                    "kind":"model","attempt_id":self.id,"generation":self.options.generation,
                }),
                "",
            )
            .await?;
        let tunnel = segment(grant["tunnel_id"].as_str().unwrap_or_default())?;
        self.stream(
            &format!("runners/me/browser-exit/tunnels/{tunnel}{path}"),
            body,
            beta,
        )
        .await
    }

    async fn browser(&self, body: &Value) -> Result<Value> {
        if body["verb"] != "open" {
            return self.page.lock().unwrap().command(body);
        }
        let bot = self.options.bot.as_deref().unwrap_or(&self.id);
        {
            let state = self.integrations.0.state.lock().unwrap();
            ensure!(
                state.browser != Some(false)
                    && state
                        .bots
                        .as_ref()
                        .is_none_or(|bots| bots.iter().any(|b| b == bot)),
                "exit disabled"
            );
        }
        let url = reqwest::Url::parse(body["url"].as_str().unwrap_or_default())?;
        let host = url.host_str().unwrap_or_default();
        let port = url.port_or_known_default().unwrap_or_default();
        ensure!(
            host.ends_with(".invalid")
                && url.username().is_empty()
                && url.password().is_none()
                && matches!((url.scheme(), port), ("http", 80) | ("https", 443)),
            "bad fixture site"
        );
        let mut grant = self
            .integrations
            .0
            .hub
            .post(
                "runners/me/browser-exit/tunnels",
                &json!({"host":host,"port":port,"bot":bot}),
                "",
            )
            .await?;
        self.page.lock().unwrap().navigate(grant["page"].take())?;
        Ok(json!({"opened":true}))
    }
}
