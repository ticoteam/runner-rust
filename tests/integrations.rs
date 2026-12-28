use anyhow::Result;
use axum::body::Bytes;
use axum::extract::OriginalUri;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use runner_rust::delivery::notices::Notices;
use runner_rust::hub::{Heartbeat, Hub};
use runner_rust::integrations::{Integrations, Voice, mcp, screen_enabled};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;

type Log = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn fixture(root: &Path) -> Result<(Integrations, Log)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let log = Log::default();
    let seen = log.clone();
    let app = Router::new().fallback(
        move |OriginalUri(uri): OriginalUri, headers: HeaderMap, body: Bytes| {
            let seen = seen.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-runner");
                seen.lock().unwrap().push((uri.to_string(), body.to_vec()));
                reply(uri.path(), &body, headers)
            }
        },
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((Integrations::new(Hub::new(&origin)?, root)?, log))
}

fn reply(path: &str, body: &[u8], headers: HeaderMap) -> Response {
    let data = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let answer = match path {
        "/api/v2/runners/me/browser-exit/tunnels" if data["kind"] == "model" => {
            assert_eq!(data["attempt_id"], "turn");
            json!({"tunnel_id":"one"})
        }
        "/api/v2/runners/me/browser-exit/tunnels" => {
            assert_eq!(data["host"], "site.invalid");
            json!({"page":{"title":"Demo","elements":[
                {"role":"textbox","label":"Search"},
                {"role":"textbox","type":"password","value":"omit"},
                {"role":"button","label":"Next"}
            ]}})
        }
        "/api/v2/runners/me/screen/sessions" => json!({"sessions":[
            {"session_id":"view","control":"true"},
            {"session_id":"input","control":true},
            {"session_id":"other","control":true,"display":":123"}
        ]}),
        "/api/v2/attempts/turn/inputs" => json!({"call_voice":{"text":"hello"}}),
        "/api/v2/chat/completions" => {
            return (
                [("content-type", "text/event-stream")],
                "data: one\n\ndata: two\n\n",
            )
                .into_response();
        }
        "/api/v2/tool-proxy/redirect" => {
            return (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", "/api/v2/other")],
            )
                .into_response();
        }
        "/api/v2/tool-proxy/calendar" => json!({"events":[]}),
        "/api/v2/runners/me/browser-exit/tunnels/one/v1/messages" => json!({"text":"ok"}),
        "/api/v2/runners/me/browser-exit/tunnels/one/backend-api/codex/responses" => {
            json!({"response":"ok"})
        }
        "/api/v2/files/dates" => json!({"known":["reports/already.md"]}),
        "/api/v2/files/uploads" => {
            if !body.is_empty() {
                assert_eq!(headers["content-type"], "application/octet-stream");
            }
            assert!(
                headers["idempotency-key"]
                    .to_str()
                    .unwrap()
                    .starts_with("file:ops:")
            );
            if body == b"retry" {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if body == b"rejected" {
                return StatusCode::FORBIDDEN.into_response();
            }
            json!({"received":true})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(answer).into_response()
}

#[tokio::test]
async fn relay_allowlist_streaming_redirect_denial_and_revocation() -> Result<()> {
    let temp = tempdir()?;
    let (services, log) = fixture(temp.path()).await?;
    let blank = services.start_turn("idle", &json!({})).await?;
    assert!(blank.environment().is_empty());
    let options = json!({"tools":[{"service":"calendar","env":"CALENDAR",
        "mcp":{"url":"https://calendar.invalid/mcp"}}], "synthetic_integrations":{
        "gateway":true, "tools":["calendar","redirect"], "model":"claude",
        "voice":"call-1","generation":3
    }});
    let lease = services.start_turn("turn", &options).await?;
    let env = lease.environment();
    let base = env["SYNTHETIC_RELAY_URL"].clone();
    let token = env["SYNTHETIC_RELAY_TOKEN"].clone();
    let servers: Value = serde_json::from_str(&env["SYNTHETIC_MCP_SERVERS"])?;
    assert_eq!(servers["calendar"]["url"], format!("{base}/tools/calendar"));
    assert!(!env["SYNTHETIC_MCP_SERVERS"].contains(&token));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    let request = |path: &str| {
        client
            .post(format!("{base}/{path}"))
            .bearer_auth(&token)
            .json(&json!({}))
    };
    assert_eq!(
        client
            .post(format!("{base}/chat/completions"))
            .json(&json!({}))
            .send()
            .await?
            .status(),
        401
    );
    let sse = request("chat/completions").send().await?;
    assert_eq!(sse.headers()["content-type"], "text/event-stream");
    assert_eq!(sse.text().await?, "data: one\n\ndata: two\n\n");
    let message: Value = request("v1/messages?beta=true")
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(message["text"], "ok");
    assert_eq!(
        request("backend-api/codex/responses")
            .send()
            .await?
            .status(),
        502
    );
    assert_eq!(request("tools/unknown").send().await?.status(), 502);
    assert_eq!(request("tools/redirect").send().await?.status(), 502);
    assert_eq!(request("tools/calendar").send().await?.status(), 200);
    let frames = Notices::default().feed(
        b"event: runner\ndata: {\"kind\":\"voice_inputs\",\"attempt_id\":\"turn\",\"call_id\":\"call-1\"}\n\n"
    )?;
    services.notice(&frames[0]).await?;
    let voice: Value = tokio::time::timeout(
        Duration::from_secs(1),
        request("voice/inputs")
            .json(&json!({"phase":"busy","wait":true}))
            .send(),
    )
    .await??
    .json()
    .await?;
    assert_eq!(voice["text"], "hello");
    services.heartbeat(&Heartbeat {
        model_exit: Some(false),
        ..Heartbeat::default()
    });
    assert_eq!(request("v1/messages").send().await?.status(), 502);
    let count = log.lock().unwrap().len();
    drop(lease);
    let late = request("tools/calendar").send().await;
    assert!(late.is_err() || !late?.status().is_success());
    assert_eq!(log.lock().unwrap().len(), count);
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|(p, _)| p.ends_with("inputs?voice=busy"))
    );
    Ok(())
}

#[tokio::test]
async fn browser_fixture_references_and_view_only_screen() -> Result<()> {
    let temp = tempdir()?;
    let (services, _) = fixture(temp.path()).await?;
    let cfg = json!({"synthetic_integrations":{"browser":true,"screen":true}});
    assert!(services.start_turn("turn", &cfg).await.is_err());
    services.set_screen(true);
    let lease = services.start_turn("turn", &cfg).await?;
    let other = services.start_turn("also", &cfg).await?;
    assert_ne!(
        lease.environment()["SYNTHETIC_DISPLAY"],
        other.environment()["SYNTHETIC_DISPLAY"]
    );
    let env = lease.environment();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let send = |path: &str, value: Value| {
        client
            .post(format!("{}/{path}", env["SYNTHETIC_RELAY_URL"]))
            .bearer_auth(&env["SYNTHETIC_RELAY_TOKEN"])
            .json(&value)
            .send()
    };
    assert_eq!(
        send("browser", json!({"verb":"open","url":"http://127.0.0.1"}))
            .await?
            .status(),
        502
    );
    assert_eq!(
        send(
            "browser",
            json!({"verb":"open","url":"https://site.invalid"})
        )
        .await?
        .status(),
        200
    );
    let page: Value = send("browser", json!({"verb":"read"}))
        .await?
        .json()
        .await?;
    assert!(page["elements"][1].get("value").is_none());
    let action = json!({"verb":"fill","ref":page["elements"][0]["ref"],"value":"test"});
    services.refresh_screens().await?;
    for (id, expected) in [("view", 502), ("other", 502), ("input", 200)] {
        assert_eq!(
            send(
                "screen",
                json!({"session_id":id,"verb":"input","action":action})
            )
            .await?
            .status(),
            expected
        );
    }
    let second: Value = send("browser", json!({"verb":"read"}))
        .await?
        .json()
        .await?;
    assert_eq!(second["elements"][0]["value"], "test");
    assert_eq!(send("browser", action).await?.status(), 502);
    services.set_screen(false);
    assert!(services.screen_status().is_none());
    assert_eq!(
        send("screen", json!({"session_id":"input","verb":"view"}))
            .await?
            .status(),
        502
    );
    Ok(())
}

#[tokio::test]
async fn files_date_first_recheck_changed_content_and_retained_retry_state() -> Result<()> {
    let temp = tempdir()?;
    let (services, log) = fixture(temp.path()).await?;
    let checkout = temp.path().join("checkout");
    let dir = checkout.join("reports");
    fs::create_dir_all(&dir)?;
    for (name, body) in [
        ("already.md", "known"),
        ("report.md", "report"),
        ("retry.csv", "retry"),
        ("fail.txt", "rejected"),
        ("password.txt", "blocked"),
        ("program.txt", "#!/bin/sh"),
    ] {
        fs::write(dir.join(name), body)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("report.md"), dir.join("link.md"))?;
        fs::hard_link(dir.join("program.txt"), dir.join("hard.txt"))?;
    }
    let first = services.publish("ops", &checkout).await?;
    assert_eq!(
        (first.known, first.synced, first.pending, first.failed),
        (1, 1, 1, 1)
    );
    assert!(first.refused >= 2);
    {
        let requests = log.lock().unwrap();
        assert!(requests[0].0.ends_with("files/dates"));
        assert!(
            requests
                .iter()
                .any(|(path, _)| path.contains("sync=failed"))
        );
        assert!(
            !requests
                .iter()
                .any(|(_, body)| body == b"known" || body == b"blocked")
        );
    }
    fs::write(dir.join("retry.csv"), "updated")?;
    let (restart, _) = fixture(temp.path()).await?;
    let next = restart.publish("ops", &checkout).await?;
    assert_eq!(
        (next.known, next.synced, next.pending, next.failed),
        (2, 1, 0, 1)
    );
    assert!(
        restart
            .publish_turn("ops", "a", &checkout, &json!({"files":{"publish":["../"]}}))
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn voice_dedup_interrupt_screen_policy_and_mcp_placeholders() -> Result<()> {
    let mut call = Voice::default();
    assert!(call.question("one", "Hello", "note")?.contains("note"));
    call.delta("one", "Hi")?;
    assert_eq!(call.answer("one", "Hi there")?, "Hi there");
    assert!(!call.question("two", "Hello", "note")?.contains("note"));
    assert_eq!(call.interrupt().as_deref(), Some("two"));
    assert!(call.delta("two", "ignored").is_err());
    call.close();
    assert!(call.question("three", "Hello", "note").is_err());
    assert!(screen_enabled(None, None, true));
    assert!(!screen_enabled(Some(&json!(true)), Some("off"), true));
    let tool = json!({"service":"calendar","env":"CALENDAR","mcp":{
        "url":"https://calendar.invalid/mcp", "headers":{"Authorization":"Bearer ${CALENDAR}"}
    }});
    let url = "http://127.0.0.1:12345";
    let missing = mcp::plan(
        std::slice::from_ref(&tool),
        &BTreeSet::new(),
        &["http"],
        url,
    )?;
    assert_eq!(missing.omitted, ["calendar"]);
    let granted = BTreeSet::from(["CALENDAR".to_owned()]);
    let plan = mcp::plan(&[tool.clone(), tool.clone()], &granted, &["http"], url)?;
    assert_eq!(
        plan.servers["calendar_2"]["url"],
        format!("{url}/tools/calendar")
    );
    let mut invalid = tool;
    invalid["mcp"]["headers"]["Authorization"] = json!("Bearer ${OTHER}");
    assert!(mcp::plan(&[invalid], &granted, &["http"], url).is_err());
    Ok(())
}

#[tokio::test]
async fn synthetic_child_reaches_codex_only_while_the_lease_is_live() -> Result<()> {
    // Use the compiled test binary itself as a fake CLI. It inherits only the
    // synthetic lease values, with no external helper or real account needed.
    if std::env::var_os("SYNTHETIC_RELAY_TEST_CHILD").is_some() {
        let url = std::env::var("SYNTHETIC_RELAY_URL")?;
        Hub::new(&url)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?;
        let reply: Value = client
            .post(format!("{url}/backend-api/codex/responses"))
            .bearer_auth(std::env::var("SYNTHETIC_RELAY_TOKEN")?)
            .json(&json!({"input":"synthetic"}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(reply["response"], "ok");
        return Ok(());
    }
    let temp = tempdir()?;
    let (services, log) = fixture(temp.path()).await?;
    let config = json!({"synthetic_integrations":{"model":"codex"}});
    let lease = services.start_turn("turn", &config).await?;
    let status = tokio::process::Command::new(std::env::current_exe()?)
        .stdout(std::process::Stdio::null())
        .args([
            "--exact",
            "synthetic_child_reaches_codex_only_while_the_lease_is_live",
            "--test-threads=1",
        ])
        .current_dir(temp.path())
        .env_clear()
        .env("SYNTHETIC_RELAY_TEST_CHILD", "1")
        .envs(lease.environment())
        .kill_on_drop(true)
        .status()
        .await?;
    drop(lease);
    assert!(status.success());
    assert_eq!(log.lock().unwrap().len(), 2);
    Ok(())
}
