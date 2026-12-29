//! Validate synthetic MCP declarations without contacting their advertised URLs.
//! Render only relay addresses and placeholders for the child process.

use super::Lease;
use anyhow::{Result, ensure};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use tokio::process::Command;

const RELAY: &str = "SYNTHETIC_RELAY_TOKEN";
const MARKER: &str = "SYNTHETIC_MCP_GRANT";
const FIXTURE: &str = "fixture-grant";

/// Intersect declarations with the pinned harness capabilities before spawn.
/// The ACP agent cannot opt a harness into transports its manifest excludes.
pub(super) fn transports(runtime: &str, config: &Value) -> &'static [&'static str] {
    match runtime {
        "claude" | "claude-code" if config["managed_mcp"] != true => &["http", "sse"],
        "codex" | "pi" => &["http"],
        _ => &[],
    }
}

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
    let mut used = BTreeSet::from([String::from("tico")]);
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
        let raw_url = server.url.trim();
        let url = Url::parse(raw_url)?;
        ensure!(
            raw_url.len() <= 500
                && !raw_url.contains('$')
                && !raw_url.chars().any(char::is_whitespace)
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
        if !env.is_empty() && !granted.contains(env) {
            plan.omitted.push(name.to_owned());
            continue;
        }
        let base_name = name.to_ascii_lowercase();
        let mut label = base_name.clone();
        let mut suffix = 2;
        while !used.insert(label.clone()) {
            label = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        if !transports.contains(&transport) {
            plan.omitted.push(name.to_owned());
            continue;
        }
        let mut headers = server.headers;
        headers.retain(|k, _| !k.eq_ignore_ascii_case("authorization"));
        // A declared variable may be HOME or another meaningful child variable.
        // Never let a provider expand that name, even with a cleared environment.
        for value in headers.values_mut() {
            *value = value.replace(&placeholder, &format!("${{{MARKER}}}"));
        }
        headers.insert("Authorization".into(), format!("Bearer ${{{RELAY}}}"));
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

/// A launch is built only from a runner-owned relay lease. Config supplied in
/// the turn itself cannot select another address, command or agent directory.
#[derive(Default)]
pub(crate) enum Launch {
    #[default]
    Empty,
    Codex(Value),
    Claude(String),
    Pi {
        _directory: tempfile::TempDir,
    },
}

impl Launch {
    pub(crate) fn prepare(
        runtime: &str,
        settings: &Value,
        lease: &Lease,
        home: &Path,
        cmd: &mut Command,
    ) -> Result<Self> {
        if matches!(runtime, "claude" | "claude-code") {
            cmd.env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
                .env("ENABLE_TOOL_SEARCH", "true");
            if ["thread_id", "fork_from"].iter().any(|key| {
                settings[*key]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
            }) {
                cmd.env("MCP_CONNECTION_NONBLOCKING", "0");
            }
        }
        let gateway = if runtime == "pi" {
            crate::providers::pi_gateway(settings, lease)
        } else {
            None
        };
        let raw = lease.environment().get("SYNTHETIC_MCP_SERVERS");
        let planned: BTreeMap<String, Server> = match raw {
            Some(raw) => {
                cmd.env_remove("SYNTHETIC_MCP_SERVERS");
                serde_json::from_str(raw)?
            }
            None if gateway.is_some() => BTreeMap::new(),
            None => return Ok(Self::Empty),
        };
        let mut servers = Map::new();
        let allowed = transports(runtime, settings);
        for (name, server) in planned {
            let transport = server.transport.as_deref().unwrap_or("http");
            if !allowed.contains(&transport) {
                continue;
            }
            if server.headers.len() > 1 {
                cmd.env(MARKER, FIXTURE);
            }
            let row = match runtime {
                "codex" => codex_table(&server),
                "pi" => json!({
                    "url":server.url, "headers":server.headers, "exposure":"deferred"
                }),
                _ => json!({
                    "url":server.url, "headers":server.headers, "type":transport
                }),
            };
            servers.insert(name, row);
        }
        if servers.is_empty() && gateway.is_none() {
            return Ok(Self::Empty);
        }
        if runtime == "codex" {
            return Ok(Self::Codex(Value::Object(servers)));
        }
        let config = json!({"mcpServers":servers});
        if runtime == "pi" {
            let dir = tempfile::Builder::new()
                .prefix("pi-agent-")
                .tempdir_in(home)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
            }
            let write = |name: &str, data: &Value| -> Result<()> {
                let mut file = std::fs::File::create_new(dir.path().join(name))?;
                file.write_all(&serde_json::to_vec(data)?)?;
                Ok(())
            };
            write("mcp.json", &config)?;
            if let Some((settings, catalog)) = gateway {
                write("settings.json", &settings)?;
                write("models.json", &catalog)?;
            } else {
                // No OpenRouter window is known. Leave the reserve to Pi.
                write("settings.json", &json!({}))?;
            }
            cmd.env("PI_CODING_AGENT_DIR", dir.path());
            return Ok(Self::Pi { _directory: dir });
        }
        Ok(Self::Claude(config.to_string()))
    }
}

fn codex_table(server: &Server) -> Value {
    let mut table = json!({"url":server.url,"bearer_token_env_var":RELAY});
    for (name, value) in &server.headers {
        if name != "Authorization" {
            if value.starts_with("Bearer ") {
                table["http_headers"][name] = json!(format!("Bearer {FIXTURE}"));
            } else {
                table["env_http_headers"][name] = json!(MARKER);
            }
        }
    }
    table
}

/// Merge granted or remote MCP tables into existing Codex config tables
/// without ever overwriting an existing entry (such as `tico` or `bot_*`).
pub fn merge_codex_tables(tables: &mut Map<String, Value>, remote: Map<String, Value>) {
    for (name, table) in remote {
        let key = if name != "tico" && !tables.contains_key(&name) {
            name
        } else {
            let base = format!("bot_{name}");
            if !tables.contains_key(&base) {
                base
            } else {
                let mut suffix = 2usize;
                loop {
                    let candidate = format!("{base}_{suffix}");
                    if !tables.contains_key(&candidate) {
                        break candidate;
                    }
                    suffix += 1;
                }
            }
        };
        tables.insert(key, table);
    }
}
