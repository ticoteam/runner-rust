//! Inspect only the fixture command, open frames and temporary files. The
//! single request below travels over the generated route to a loopback hub.
use anyhow::Result;
use axum::{Json, Router, routing::post};
use runner_rust::hub::Hub;
use runner_rust::integrations::{Integrations, Lease};
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use tempfile::tempdir;
use tokio::process::Command;

fn settings(runtime: &str) -> Value {
    json!({
        "runtime":runtime,
        "tools":[
            {"service":"News","mcp":{"url":"https://news.invalid/feed","transport":"sse"}},
            {"service":"Calendar","env":"HOME","mcp":{
                "url":"https://calendar.invalid/mcp",
                "headers":{"Authorization":"Bearer ${HOME}","X-Key":"${HOME}","X-Extra":"Bearer ${HOME}"}
            }},
            {"service":"tico","mcp":{"url":"https://fixture.invalid/tools"}},
            {"service":"hidden","mcp":{"url":"https://hidden.invalid/tools"}}
        ],
        "synthetic_integrations":{"tools":["News","Calendar","tico"]},
        "mcp_servers":{"untrusted":{"url":"https://untrusted.invalid"}},
        "mcpServers":[{"name":"untrusted","command":"unused"}]
    })
}

struct Prepared {
    provider: Adapter,
    env: BTreeMap<String, String>,
    lease: Lease,
}

async fn prepare(home: &Path, config: Value, hub: &Hub) -> Result<Prepared> {
    let runtime = config["runtime"].as_str().unwrap();
    let integrations = Integrations::new(hub.clone(), home)?;
    let lease = integrations.start_turn("fixture", &config).await?;
    let mut provider = Adapter::new(runtime, config.clone())?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.env_clear().envs(lease.environment());
    provider.configure_mcp(runtime, &lease, home, &mut cmd)?;
    let env: BTreeMap<_, _> = cmd
        .as_std()
        .get_envs()
        .filter_map(|(key, value)| Some((key.to_str()?.to_owned(), value?.to_str()?.to_owned())))
        .collect();
    assert!(!env.contains_key("SYNTHETIC_MCP_SERVERS"));
    assert!(!env.contains_key("HOME"));
    Ok(Prepared {
        provider,
        env,
        lease,
    })
}

fn request(provider: &mut Adapter, id: u64, result: Value, method: &str) -> Value {
    provider
        .receive(json!({"jsonrpc":"2.0","id":id,"result":result}))
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Write(frame) if frame["method"] == method => Some(frame["params"].clone()),
            _ => None,
        })
        .unwrap()
}

#[tokio::test]
async fn codex_thread_config_reaches_only_the_granted_relay() -> Result<()> {
    let home = tempdir()?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let app = Router::new().route(
        "/api/v2/tool-proxy/Calendar",
        post(|Json(body): Json<Value>| async move { Json(body) }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()?;
    for (field, method) in [
        ("thread_id", "thread/resume"),
        ("fork_from", "thread/fork"),
        ("", "thread/start"),
    ] {
        let mut config = settings("codex");
        if !field.is_empty() {
            config[field] = json!("saved");
        }
        let mut launch = prepare(home.path(), config, &hub).await?;
        let env = &launch.env;
        launch.provider.begin("hello");
        let params = request(&mut launch.provider, 1, json!({}), method);
        assert!(!params.to_string().contains(&env["SYNTHETIC_RELAY_TOKEN"]));
        let servers = &params["config"]["mcp_servers"];
        assert_eq!(servers.as_object().unwrap().len(), 2);
        assert_eq!(servers["tico_2"]["url"], env["TICO_TOOL_TICO_URL"]);
        let calendar = &servers["calendar"];
        assert_eq!(
            calendar,
            &json!({
                "url":env["TICO_TOOL_CALENDAR_URL"],
                "bearer_token_env_var":"SYNTHETIC_RELAY_TOKEN",
                "env_http_headers":{"X-Key":"SYNTHETIC_MCP_GRANT"},
                "http_headers":{"X-Extra":"Bearer fixture-grant"}
            })
        );
        assert_eq!(env["SYNTHETIC_MCP_GRANT"], "fixture-grant");
        let body = json!({"jsonrpc":"2.0","method":"tools/list","id":1});
        let reply = client
            .post(calendar["url"].as_str().unwrap())
            .bearer_auth(&env[calendar["bearer_token_env_var"].as_str().unwrap()])
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        assert_eq!(reply, body);
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn claude_argv_preserves_placeholders_and_obeys_managed_policy() -> Result<()> {
    let home = tempdir()?;
    let hub = Hub::new("http://127.0.0.1:12991")?;
    for runtime in ["claude", "claude-code"] {
        let mut config = settings(runtime);
        config["thread_id"] = json!("saved");
        config["compact_at"] = json!(300_000);
        let launch = prepare(home.path(), config.clone(), &hub).await?;
        assert_eq!(launch.env["CLAUDE_CODE_DISABLE_AUTO_MEMORY"], "1");
        assert_eq!(launch.env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "300000");
        let args = launch.provider.args();
        assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
        let raw = &args[args.iter().position(|a| a == "--mcp-config").unwrap() + 1];
        assert!(!raw.contains(&launch.env["SYNTHETIC_RELAY_TOKEN"]));
        assert!(!raw.contains("HOME") && !raw.contains(".invalid"));
        let parsed: Value = serde_json::from_str(raw)?;
        let servers = &parsed["mcpServers"];
        assert_eq!(servers.as_object().unwrap().len(), 3);
        assert_eq!(servers["news"]["type"], "sse");
        assert_eq!(servers["news"]["url"], launch.env["TICO_TOOL_NEWS_URL"]);
        assert_eq!(servers["calendar"]["type"], "http");
        assert_eq!(
            servers["calendar"]["headers"]["Authorization"],
            "Bearer ${SYNTHETIC_RELAY_TOKEN}"
        );
        assert_eq!(servers["tico_2"]["url"], launch.env["TICO_TOOL_TICO_URL"]);
        assert_eq!(launch.env["ENABLE_CLAUDEAI_MCP_SERVERS"], "false");
        assert_eq!(launch.env["ENABLE_TOOL_SEARCH"], "true");
        assert_eq!(launch.env["MCP_CONNECTION_NONBLOCKING"], "0");
        config["managed_mcp"] = json!(true);
        let managed = prepare(home.path(), config, &hub).await?;
        let args = managed.provider.args();
        assert!(!args.iter().any(|s| s.contains("mcp-config")));
        let env = managed.lease.environment();
        assert!(!env.contains_key("SYNTHETIC_MCP_SERVERS"));
    }
    Ok(())
}

#[tokio::test]
async fn pi_agent_files_are_private_per_launch_and_cleaned_on_drop() -> Result<()> {
    let home = tempdir()?;
    let hub = Hub::new("http://127.0.0.1:12991")?;
    let first = prepare(home.path(), settings("pi"), &hub).await?;
    let second = prepare(home.path(), settings("pi"), &hub).await?;
    let path = |p: &Prepared| Path::new(&p.env["PI_CODING_AGENT_DIR"]).join("mcp.json");
    let a = path(&first);
    let b = path(&second);
    assert!(a != b && a.starts_with(home.path()) && b.starts_with(home.path()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = a.parent().unwrap().metadata()?.permissions();
        assert_eq!(permissions.mode() & 0o777, 0o700);
    }
    for launch in [&first, &second] {
        let raw = std::fs::read_to_string(path(launch))?;
        assert!(!raw.contains(&launch.env["SYNTHETIC_RELAY_TOKEN"]));
        assert!(!raw.contains("HOME") && !raw.contains(".invalid"));
        let parsed: Value = serde_json::from_str(&raw)?;
        let servers = &parsed["mcpServers"];
        assert_eq!(servers.as_object().unwrap().len(), 2);
        assert_eq!(
            servers["calendar"]["url"],
            launch.env["TICO_TOOL_CALENDAR_URL"]
        );
        assert_eq!(servers["calendar"]["exposure"], "deferred");
        assert_eq!(
            servers["calendar"]["headers"]["X-Key"],
            "${SYNTHETIC_MCP_GRANT}"
        );
        let args = launch.provider.args();
        let tools = &args[args.iter().position(|s| s == "--tools").unwrap() + 1];
        assert!(tools.split(',').any(|s| s == "tool_search"));
        assert!(!tools.contains("mcp__"));
    }
    drop(first);
    assert!(!a.parent().unwrap().exists() && b.exists());
    drop(second);
    assert!(!b.parent().unwrap().exists());
    let blank = prepare(home.path(), json!({"runtime":"pi"}), &hub).await?;
    assert!(blank.env.is_empty());
    Ok(())
}

#[tokio::test]
async fn acp_agent_capabilities_cannot_override_the_harness() -> Result<()> {
    let home = tempdir()?;
    let hub = Hub::new("http://127.0.0.1:12991")?;
    for method in ["session/new", "session/load", "session/resume"] {
        let mut config = settings("antigravity");
        if method != "session/new" {
            config["thread_id"] = json!("saved");
        }
        let mut launch = prepare(home.path(), config, &hub).await?;
        let env = launch.lease.environment();
        assert!(!env.contains_key("SYNTHETIC_MCP_SERVERS"));
        launch.provider.begin("hello");
        let mut caps = json!({"mcpCapabilities":{"http":true,"sse":true},"loadSession":true});
        if method == "session/resume" {
            caps["sessionCapabilities"] = json!({"resume":{}});
        }
        request(
            &mut launch.provider,
            1,
            json!({"agentCapabilities":caps}),
            "authenticate",
        );
        let params = request(&mut launch.provider, 2, json!({}), method);
        assert_eq!(params["mcpServers"], json!([]));
    }
    Ok(())
}
