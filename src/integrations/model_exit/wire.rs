//! Exactly one bounded JSON call per development socket. Model host names
//! are protocol labels only. No address from a frame is ever resolved.
use super::{BAD, BUSY, Socket, UNAVAILABLE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{fmt::Write, time::Duration};
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;

const BODY: usize = 32 * 1024 * 1024;
const HEAD: usize = 16 * 1024;
type Result<T> = std::result::Result<T, &'static str>;

fn head(provider: &str, raw: &[u8]) -> Option<(Value, usize)> {
    let mut lines = std::str::from_utf8(raw).ok()?.split("\r\n");
    let path = lines
        .next()?
        .strip_prefix("POST ")?
        .strip_suffix(" HTTP/1.1")?;
    let (authority, names): (_, &[&str]) = match provider {
        "claude"
            if matches!(
                path,
                "/v1/messages"
                    | "/v1/messages?beta=true"
                    | "/v1/messages/count_tokens"
                    | "/v1/messages/count_tokens?beta=true"
            ) =>
        {
            (
                "api.anthropic.com",
                &["anthropic-version", "anthropic-beta"],
            )
        }
        "codex"
            if matches!(
                path,
                "/backend-api/codex/responses" | "/backend-api/codex/responses/compact"
            ) =>
        {
            (
                "chatgpt.com",
                &[
                    "openai-beta",
                    "originator",
                    "session_id",
                    "conversation_id",
                    "x-codex-turn-state",
                ],
            )
        }
        _ => return None,
    };
    let mut fields = HeaderMap::new();
    for line in lines {
        let (key, value) = line.split_once(':')?;
        let key = HeaderName::from_bytes(key.as_bytes()).ok()?;
        let value = HeaderValue::from_str(value.trim_matches([' ', '\t'])).ok()?;
        if fields.try_insert(key, value).ok()?.is_some() {
            return None;
        }
    }
    if fields.get("host")? != authority
        || [
            "transfer-encoding",
            "content-encoding",
            "expect",
            "trailer",
            "upgrade",
        ]
        .iter()
        .any(|&k| fields.contains_key(k))
        || fields.get("connection").is_some_and(|v| {
            !matches!(
                v.to_str().unwrap_or("").to_ascii_lowercase().as_str(),
                "keep-alive" | "close"
            )
        })
    {
        return None;
    }
    let count = fields.get("content-length")?.to_str().ok()?;
    if !count.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count = count.parse::<usize>().ok().filter(|v| *v <= BODY)?;
    let mut headers = json!({});
    for name in names.iter().copied().chain(["accept", "content-type"]) {
        if let Some(value) = fields.get(name) {
            headers[name] = json!(value.to_str().ok()?);
        }
    }
    Some((json!({"path":path,"headers":headers}), count))
}

async fn frame(socket: &mut Socket) -> Result<axum::body::Bytes> {
    while let Some(Ok(msg)) = socket.next().await {
        match msg {
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Binary(bytes) => return Ok(bytes),
            _ => break,
        }
    }
    Err(BAD)
}

pub(super) async fn read<'a>(
    socket: &mut Socket,
    provider: &str,
    budget: &'a Semaphore,
) -> Result<(Value, SemaphorePermit<'a>)> {
    let mut prefix = Vec::new();
    let (mut request, count, mut body) = loop {
        let bytes = frame(socket).await?;
        if bytes.is_empty() {
            return Err(BAD);
        }
        let offset = prefix.len().saturating_sub(3);
        prefix.extend_from_slice(&bytes);
        if let Some(index) = prefix[offset..].windows(4).position(|w| w == b"\r\n\r\n") {
            let end = index + offset;
            if end > HEAD {
                return Err(BAD);
            }
            let (request, count) = head(provider, &prefix[..end]).ok_or(BAD)?;
            break (request, count, prefix.split_off(end + 4));
        }
        if prefix.len() > HEAD + 3 {
            return Err(BAD);
        }
    };
    if body.len() > count {
        return Err(BAD);
    }
    let permit = timeout(
        Duration::from_millis(250),
        budget.acquire_many(count.div_ceil(1024) as u32),
    )
    .await
    .map_err(|_| BUSY)?
    .map_err(|_| BUSY)?;
    loop {
        let bytes = frame(socket).await?;
        if bytes.is_empty() {
            break;
        }
        if bytes.len() > count - body.len() {
            return Err(BAD);
        }
        body.extend_from_slice(&bytes);
    }
    if body.len() != count {
        return Err(BAD);
    }
    request["body"] = serde_json::from_slice(&body).map_err(|_| BAD)?;
    Ok((request, permit))
}

async fn send(socket: &mut Socket, bytes: Vec<u8>) -> Result<()> {
    socket
        .send(Message::binary(bytes))
        .await
        .map_err(|_| UNAVAILABLE)
}

pub(super) async fn respond(socket: &mut Socket, reply: Value) -> Result<()> {
    let code = reply["status"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .and_then(|n| StatusCode::from_u16(n).ok())
        .ok_or(UNAVAILABLE)?;
    if code.is_redirection() {
        return Err("model_exit_redirect");
    }
    let fields = reply["headers"].as_object().ok_or(UNAVAILABLE)?;
    let mut result = format!(
        "HTTP/1.1 {} {}\r\n",
        code.as_u16(),
        code.canonical_reason().unwrap_or("")
    );
    let mut typed = false;
    for (key, value) in fields {
        let key = key.to_ascii_lowercase();
        if !matches!(
            key.as_str(),
            "content-type"
                | "retry-after"
                | "x-should-retry"
                | "request-id"
                | "x-request-id"
                | "openai-request-id"
                | "x-openai-request-id"
        ) && !key.starts_with("anthropic-ratelimit-unified-")
            && !key.starts_with("x-codex-")
        {
            continue;
        }
        let label = HeaderName::from_bytes(key.as_bytes()).map_err(|_| UNAVAILABLE)?;
        let value = value.as_str().ok_or(UNAVAILABLE)?;
        HeaderValue::from_str(value).map_err(|_| UNAVAILABLE)?;
        typed |= label == "content-type";
        write!(result, "{label}: {value}\r\n").map_err(|_| UNAVAILABLE)?;
    }
    if !typed {
        result.push_str("Content-Type: application/octet-stream\r\n");
    }
    if code != StatusCode::NO_CONTENT {
        result.push_str("Transfer-Encoding: chunked\r\n");
    }
    result.push_str("Connection: close\r\n\r\n");
    send(socket, result.into_bytes()).await?;
    if code != StatusCode::NO_CONTENT {
        let body = reply["body"].as_str().ok_or(UNAVAILABLE)?;
        for bytes in body.as_bytes().chunks(65536) {
            let mut chunk = format!("{:X}\r\n", bytes.len()).into_bytes();
            chunk.extend_from_slice(bytes);
            chunk.extend_from_slice(b"\r\n");
            send(socket, chunk).await?;
        }
        send(socket, b"0\r\n\r\n".to_vec()).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_requests_require_a_single_identity_and_explicit_bounded_length() {
        let request = |method: &str, route: &str, host: &str, length: usize, more: &str| {
            let raw = format!(
                "{method} {route} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {length}{more}"
            );
            head("claude", raw.as_bytes())
        };
        let path = "/v1/messages/count_tokens?beta=true";
        let host = "api.anthropic.com";
        assert_eq!(request("POST", path, host, BODY, "").unwrap().1, BODY);
        assert!(request("POST", path, host, BODY + 1, "").is_none());
        assert!(request("POST", path, "unknown.invalid", 5, "").is_none());
        assert!(request("GET", path, host, 5, "").is_none());
        assert!(request("POST", "/v1/messages?other=true", host, 5, "").is_none());
        for extra in [
            "Content-Encoding: gzip",
            "Transfer-Encoding: chunked",
            "host: other.invalid",
            "content-length: 5",
            "Connection: upgrade",
        ] {
            assert!(request("POST", path, host, 5, &format!("\r\n{extra}")).is_none());
        }
    }
}
