//! Synthetic model exit. Both sockets and the provider fixture are on the
//! configured loopback hub. A request can never choose a network destination.
mod wire;

use super::{
    Hub,
    channels::{Channel, Socket, TUNNELS},
};
use futures_util::SinkExt;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};
use tokio_tungstenite::tungstenite::Message;

const UNAVAILABLE: &str = "model_exit_unavailable";
const BAD: &str = "model_exit_bad_request";
const BUSY: &str = "model_exit_busy";

pub(super) async fn exchange(
    hub: Hub,
    channel: Channel,
    room: bool,
    budget: Arc<Semaphore>,
    mut socket: Socket,
    claude: bool,
    codex: bool,
) {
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
            Some("claude") if claude => "claude",
            Some("codex") if codex => "codex",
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
