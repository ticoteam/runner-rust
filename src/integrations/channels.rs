//! Managed synthetic exit channels. All sockets connect only to the
//! configured loopback hub. A request can never choose a network destination.

use super::{Hub, Integrations};
use anyhow::{Result, ensure};
use futures_util::StreamExt;
use serde_json::Value;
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
pub(super) const TUNNELS: &str = "runners/me/browser-exit/tunnels";
pub(super) type Socket = WebSocketStream<TcpStream>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Routes {
    Browser,
    Model { claude: bool, codex: bool },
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
    pub(crate) fn exits_accepted(&self, names: &Value, beat: &super::Heartbeat) {
        let has = |name: &str| {
            names
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == name))
        };
        let claude = has("model_exit_claude_v1");
        let codex = has("model_exit_codex_v1");
        let model = (beat.model_exit == Some(true) && has("model_exit_v1") && (claude || codex))
            .then_some(Routes::Model { claude, codex });
        let browser =
            (beat.browser_exit == Some(true) && has("browser_exit_v1")).then_some(Routes::Browser);
        let mut state = self.0.state.lock().unwrap();
        reconcile(&mut state.model, model, &self.0.hub);
        reconcile(&mut state.browser_exit, browser, &self.0.hub);
    }
}

fn reconcile(slot: &mut Option<Listener>, requested: Option<Routes>, hub: &Hub) {
    if let Some(routes) = requested {
        if slot
            .as_ref()
            .is_some_and(|current| current.routes == routes && !current.task.is_finished())
        {
            return;
        }
        *slot = Some(Listener {
            routes,
            task: tokio::spawn(listen(hub.clone(), routes)),
        });
    } else {
        *slot = None;
    }
}

// Connect directly to the validated hub, without following HTTP redirects.
// One-use fixture tickets replace the synthetic runner header on data sockets.
async fn connect(hub: &Hub, routes: Routes, channel: Option<&Channel>) -> Result<Socket> {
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
        if matches!(routes, Routes::Model { .. }) {
            request
                .headers_mut()
                .insert("x-tico-exit-kind", "model".parse()?);
        }
    }
    let config = WebSocketConfig::default()
        .max_frame_size(Some(131072))
        .max_message_size(Some(131072));
    let stream = TcpStream::connect(peer).await?;
    let (socket, _) = client_async_with_config(request, stream, Some(config)).await?;
    Ok(socket)
}

pub(super) struct Channel {
    pub(super) id: String,
    pub(super) ticket: String,
    pub(super) notebook: bool,
}

impl Channel {
    fn read(line: &str, routes: Routes) -> Option<Self> {
        let value: Value = serde_json::from_str(line).ok()?;
        let id = value["id"].as_str()?;
        let ticket = value["ticket"].as_str()?;
        (value["op"] == "open"
            && match routes {
                Routes::Model { .. } => value["kind"] == "model",
                Routes::Browser => value.get("kind").is_none_or(|v| v == "browser"),
            }
            && (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            && ticket.len() == 64
            && ticket.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| Self {
            id: id.into(),
            ticket: ticket.into(),
            notebook: value["host"] == "browser.invalid" && value["port"] == 80,
        })
    }
}

async fn listen(hub: Hub, routes: Routes) {
    let budget = Arc::new(Semaphore::new(256 * 1024));
    let mut active = JoinSet::new();
    let mut backoff = 1;
    loop {
        if let Ok(Ok(mut control)) =
            timeout(Duration::from_secs(5), connect(&hub, routes, None)).await
        {
            backoff = 1;
            loop {
                tokio::select! {
                    biased;
                    Some(_) = active.join_next(), if !active.is_empty() => (),
                    frame = control.next() => match frame {
                        Some(Ok(Message::Text(line))) => {
                            if let Some(channel) = Channel::read(&line,routes) {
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
    let Ok(Ok(socket)) = timeout(
        Duration::from_secs(5),
        connect(&hub, routes, Some(&channel)),
    )
    .await
    else {
        return;
    };
    match routes {
        Routes::Model { claude, codex } => {
            super::model_exit::exchange(hub, channel, room, budget, socket, claude, codex).await
        }
        Routes::Browser => {
            let _ = timeout(
                Duration::from_secs(10),
                super::browser::notebook(socket, channel.notebook, room),
            )
            .await;
        }
    }
}
