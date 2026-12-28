//! Validate synthetic MCP declarations without contacting their advertised URLs.
//! Render only relay addresses and placeholders for the child process.

use anyhow::{Result, ensure};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Server {
    url: String,
    transport: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[derive(Default, Debug)]
pub struct Plan {
    pub servers: BTreeMap<String, Value>,
    pub omitted: Vec<String>,
}

pub fn plan(
    tools: &[Value],
    granted: &BTreeSet<String>,
    transports: &[&str],
    relay: &str,
) -> Result<Plan> {
    let base = Url::parse(relay)?;
    ensure!(
        base.scheme() == "http"
            && base.host_str() == Some("127.0.0.1")
            && base.port().is_some_and(|p| p >= 1024)
            && base.username().is_empty()
            && base.password().is_none()
            && base.path() == "/"
            && base.query().is_none()
            && base.fragment().is_none(),
        "expected local relay"
    );
    let mut plan = Plan::default();
    for tool in tools {
        let Some(mcp) = tool.get("mcp") else { continue };
        let name = tool["service"].as_str().unwrap_or_default();
        ensure!(
            !name.is_empty()
                && name.len() <= 64
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "invalid service"
        );
        let env = tool["env"].as_str().unwrap_or_default();
        ensure!(
            env.bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit()),
            "invalid placeholder"
        );
        let server: Server = serde_json::from_value(mcp.clone())?;
        let url = Url::parse(&server.url)?;
        ensure!(
            server.url.len() <= 500
                && !server.url.contains('$')
                && !server.url.chars().any(char::is_whitespace)
                && url.scheme() == "https"
                && url.host_str().is_some_and(|h| h.ends_with(".invalid"))
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "expected a synthetic MCP address"
        );
        let transport = server.transport.as_deref().unwrap_or("http");
        ensure!(matches!(transport, "http" | "sse"), "invalid MCP transport");
        ensure!(server.headers.len() <= 10, "too many headers");
        let placeholder = format!("${{{env}}}");
        for (key, value) in &server.headers {
            ensure!(
                !key.is_empty()
                    && key.len() <= 64
                    && key.as_bytes()[0].is_ascii_alphanumeric()
                    && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !matches!(
                        key.to_ascii_lowercase().as_str(),
                        "host" | "connection" | "content-length" | "transfer-encoding"
                    ),
                "invalid MCP header"
            );
            ensure!(
                !env.is_empty()
                    && (value == &placeholder || value == &format!("Bearer {placeholder}")),
                "only the declared variable may be referenced"
            );
        }
        if !transports.contains(&transport) || (!env.is_empty() && !granted.contains(env)) {
            plan.omitted.push(name.to_owned());
            continue;
        }
        let mut label = name.to_owned();
        let mut suffix = 2;
        while label == "tico" || plan.servers.contains_key(&label) {
            label = format!("{name}_{suffix}");
            suffix += 1;
        }
        let mut headers = server.headers;
        headers.retain(|k, _| !k.eq_ignore_ascii_case("authorization"));
        headers.insert(
            "Authorization".into(),
            "Bearer ${SYNTHETIC_RELAY_TOKEN}".into(),
        );
        plan.servers.insert(
            label,
            json!({
                "url":base.join(&format!("tools/{name}"))?.as_str(), "transport":transport,
                "headers":headers
            }),
        );
    }
    Ok(plan)
}
