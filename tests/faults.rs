//! Run the hook in a disposable child process, never in the shared test host.
use anyhow::Result;
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

#[derive(Default)]
struct Seen {
    passes: Vec<&'static str>,
    reports: Vec<Value>,
}

type Shared = Arc<Mutex<Seen>>;

async fn handle(State(state): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let mut seen = state.lock().unwrap();
    match uri.path() {
        "/api/v2/runners/errors" if method == Method::POST => {
            seen.passes.push("errors");
            seen.reports.push(serde_json::from_slice(&body).unwrap());
            return StatusCode::NOT_FOUND.into_response();
        }
        "/api/v2/runners/desired" => seen.passes.push("desired"),
        "/api/v2/runners/assignments" => {
            seen.passes.push("assignments");
            return Json(json!([])).into_response();
        }
        "/api/v2/runners/heartbeat" => seen.passes.push("heartbeat"),
        "/api/v2/jobs/claim" => {
            seen.passes.push("claim");
            return Json(json!({"attempt":null})).into_response();
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    Json(json!({})).into_response()
}

#[tokio::test]
async fn cli_reports_first_and_survives_an_old_hub() -> Result<()> {
    for enabled in [true, false] {
        let seen = Shared::default();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let app = Router::new().fallback(handle).with_state(seen.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let root = tempfile::tempdir()?;
        let config = root.path().join("runner.json");
        let input = json!({
            "url":url, "capacity":1, "synthetic":true,
            "integrations":{"faults":{"synthetic":enabled,"panic_before_maintenance":true}}
        });
        std::fs::write(&config, input.to_string())?;
        let output = timeout(
            Duration::from_secs(25),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .env("RUST_BACKTRACE", "1")
                .current_dir(root.path())
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .arg("--config")
                .arg(config)
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        server.abort();
        assert!(output.status.success());
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
        let observed = seen.lock().unwrap();
        assert!(observed.passes.contains(&"heartbeat"));
        assert!(observed.passes.contains(&"claim"));
        if enabled {
            assert_eq!(observed.passes.first(), Some(&"errors"));
            assert_eq!(observed.reports.len(), 1);
            let report = &observed.reports[0];
            let line = report["panics"][0]["line"].as_u64().unwrap();
            assert!(line > 0);
            let expected = json!({"version":"dev","panics":[{"file":"src/main.rs","line":line}]});
            assert!(report == &expected, "unexpected panic report fields");
        } else {
            assert!(observed.reports.is_empty());
        }
    }
    Ok(())
}
