//! Synthetic model exit. Both sockets and the provider fixture are on the
//! configured loopback hub. A request can never choose a network destination.
mod wire;

use super::{Hub, Integrations};
use anyhow::{Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

const OPEN: &str = "runners/me/browser-exit/ws";
const TUNNELS: &str = "runners/me/browser-exit/tunnels";
const UNAVAILABLE: &str = "model_exit_unavailable";
const BAD: &str = "model_exit_bad_request";
const BUSY: &str = "model_exit_busy";
type Socket = WebSocketStream<TcpStream>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Routes {
    claude: bool,
    codex: bool,
}

pub(super) struct Listener {
    routes: Routes,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Integrations {
    pub(crate) fn model_accepted(&self, names: &Value, enabled: bool) {
        let has = |name: &str| {
            names
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == name))
        };
        let routes = Routes {
            claude: has("model_exit_claude_v1"),
            codex: has("model_exit_codex_v1"),
        };
        let slot = &mut self.0.state.lock().unwrap().model;
        if !enabled || !has("model_exit_v1") || !(routes.claude || routes.codex) {
            *slot = None;
        } else if !slot
            .as_ref()
            .is_some_and(|current| current.routes == routes && !current.task.is_finished())
        {
            *slot = Some(Listener {
                routes,
                task: tokio::spawn(listen(self.0.hub.clone(), routes)),
            });
        }
    }
}

// Connect directly to the validated hub, without following HTTP redirects.
// One-use fixture tickets replace the synthetic runner header on data sockets.
async fn connect(hub: &Hub, channel: Option<&Channel>) -> Result<Socket> {
    let path = channel.map_or_else(|| OPEN.to_owned(), |c| format!("{TUNNELS}/{}/exit", c.id));
    let http = hub.request(&path, None)?.build()?;
    let mut url = http.url().clone();
    let peer = url
        .socket_addrs(|| None)?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing hub address"))?;
    ensure!(peer.ip().is_loopback());
    ensure!(url.set_scheme("ws").is_ok());
    if let Some(c) = channel {
        url.query_pairs_mut().append_pair("ticket", &c.ticket);
    }
    let mut request = url.as_str().into_client_request()?;
    if channel.is_none() {
        request
            .headers_mut()
            .insert("authorization", http.headers()["authorization"].clone());
        request
            .headers_mut()
            .insert("x-tico-exit-kind", "model".parse()?);
    }
    let config = WebSocketConfig::default()
        .max_frame_size(Some(131072))
        .max_message_size(Some(131072));
    let stream = TcpStream::connect(peer).await?;
    let (socket, _) = client_async_with_config(request, stream, Some(config)).await?;
    Ok(socket)
}

struct Channel {
    id: String,
    ticket: String,
}

impl Channel {
    fn read(line: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(line).ok()?;
        let id = value["id"].as_str()?;
        let ticket = value["ticket"].as_str()?;
        (value["op"] == "open"
            && value["kind"] == "model"
            && (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            && ticket.len() == 64
            && ticket.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| Self {
            id: id.into(),
            ticket: ticket.into(),
        })
    }
}

async fn listen(hub: Hub, routes: Routes) {
    let budget = Arc::new(Semaphore::new(256 * 1024));
    let mut active = JoinSet::new();
    let mut backoff = 1;
    loop {
        if let Ok(Ok(mut control)) = timeout(Duration::from_secs(5), connect(&hub, None)).await {
            backoff = 1;
            loop {
                tokio::select! {
                    biased;
                    Some(_) = active.join_next(), if !active.is_empty() => (),
                    frame = control.next() => match frame {
                        Some(Ok(Message::Text(line))) => {
                            if let Some(channel) = Channel::read(&line) {
                                let room = active.len() < 32;
                                if active.len() < 40 {
                                    active.spawn(serve(hub.clone(), routes, channel, room, budget.clone()));
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        _ => (),
                    }
                }
            }
        }
        sleep(Duration::from_secs(backoff)).await;
        backoff = (2 * backoff).min(30);
    }
}

async fn serve(hub: Hub, routes: Routes, channel: Channel, room: bool, budget: Arc<Semaphore>) {
    let Ok(Ok(mut socket)) = timeout(Duration::from_secs(5), connect(&hub, Some(&channel))).await
    else {
        return;
    };
    let work = async {
        if !room {
            return Err(BUSY);
        }
        let receipt = hub
            .post(
                &format!("{TUNNELS}/redeem"),
                &json!({"tunnel_id":channel.id,"ticket":channel.ticket}),
                "",
            )
            .await
            .map_err(|_| UNAVAILABLE)?;
        // Require the development marker and accept no secret-bearing fields.
        let provider = match receipt["provider"].as_str() {
            Some("claude") if routes.claude => "claude",
            Some("codex") if routes.codex => "codex",
            _ => return Err(UNAVAILABLE),
        };
        if receipt != json!({"provider":provider,"synthetic":true}) {
            return Err(UNAVAILABLE);
        }
        socket
            .send(Message::text(r#"{"ok":true}"#))
            .await
            .map_err(|_| UNAVAILABLE)?;
        let (request, permit) = wire::read(&mut socket, provider, &budget).await?;
        let response = hub
            .post(&format!("synthetic/model/{provider}"), &request, "")
            .await
            .map_err(|_| UNAVAILABLE)?;
        drop(request);
        drop(permit);
        wire::respond(&mut socket, response).await
    };
    if let Err(code) = timeout(Duration::from_secs(25), work)
        .await
        .unwrap_or(Err(UNAVAILABLE))
    {
        let reason = json!({"ok":false,"error":code});
        let _ = timeout(
            Duration::from_secs(1),
            socket.send(Message::text(reason.to_string())),
        )
        .await;
    }
    let _ = timeout(Duration::from_secs(1), socket.close(None)).await;
}
