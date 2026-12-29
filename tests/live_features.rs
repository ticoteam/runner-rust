//! Change the desired response after the fallback has spoken. Wait for the
//! following heartbeat before releasing the provider or retrying completion.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, sync::Notify, time::timeout};

#[derive(Default)]
struct Record {
    step: usize,
    listings: usize,
    seen: usize,
    beat: usize,
    claimed: bool,
    opened: usize,
    rows: usize,
    receipts: Vec<String>,
    results: Vec<(String, Bytes)>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Features,
    Pushes,
    ReplayClaim,
    Empty,
    NoHost,
}

struct Hub {
    case: Case,
    initial: bool,
    change: Option<bool>,
    record: Mutex<Record>,
    hint: Notify,
    pulse: Notify,
    partial: Notify,
    pending: Notify,
    retry: Notify,
}
type Shared = Arc<Hub>;

fn refused() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":{"code":"busy","detail":"fixture busy"}})),
    )
        .into_response()
}

async fn desired(State(hub): State<Shared>) -> Response {
    let mut r = hub.record.lock().unwrap();
    r.seen = r.step;
    let enabled = match r.step {
        0 => hub.initial,
        1 => match hub.change {
            Some(next) => next,
            None => return refused(),
        },
        _ => !hub.change.unwrap_or(hub.initial),
    };
    Json(
        json!({"features":{"run_pushes":enabled,"run_failure":enabled,"limit_resets_at":enabled,
        "source_continue":enabled,"attempt_thread":true,"capacity_continue":enabled}}),
    )
    .into_response()
}

async fn hints(State(hub): State<Shared>) -> Response {
    let frames = futures_util::stream::unfold(hub, |hub| async move {
        hub.hint.notified().await;
        let frame = "event: runner\ndata: {\"kind\":\"performance\"}\n\n";
        Some((Ok::<_, Infallible>(frame), hub))
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(frames),
    )
        .into_response()
}

async fn post_to_hub(
    State(hub): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let key = headers["idempotency-key"].to_str().unwrap();
    if path == "attempts/live/complete" {
        let first = {
            let mut r = hub.record.lock().unwrap();
            r.results.push((key.to_owned(), bytes));
            r.results.len() == 1
        };
        if first {
            hub.pending.notify_one();
            hub.retry.notified().await;
            if hub.case != Case::Features {
                // The body was saved. Interrupt the response before the
                // runner receives any usable receipt.
                let lost = futures_util::stream::once(async {
                    Err::<Bytes, _>(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
                });
                return Response::new(Body::from_stream(lost));
            }
            return refused();
        }
        return Json(json!({"accepted":true})).into_response();
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let mut r = hub.record.lock().unwrap();
    let reply = match path.as_str() {
        "runners/heartbeat" => {
            r.beat = r.seen;
            hub.pulse.notify_one();
            json!({"turns_at_once":1})
        }
        "jobs/claim" if !r.claimed => {
            r.claimed = true;
            if hub.case != Case::Features {
                let mut config = json!({"runtime":"antigravity","model":"side","synthetic_case":"acp-held-limit"});
                if hub.case == Case::NoHost {
                    config["harness"] = json!("codex");
                }
                let mut attempt = json!({"id":"live","lane":"main","bot":"ops",
                    "job_id":"job","task":{"id":"issue"},"conversation":{"id":"room"},
                    "message":{"id":"message","body":"reply","from_actor":"human:fixture"},
                    "config":config,"lease_seconds":60});
                if hub.case == Case::ReplayClaim {
                    attempt["worktrees"] = json!([{"path":"tasks/issue"}]);
                }
                return Json(json!({"attempt":attempt})).into_response();
            }
            json!({"attempt":{"id":"live","lane":"main","bot":"ops","job_id":"job",
                "message":{"id":"message","body":"reply","from_actor":"human:fixture"},
                "conversation":{"id":"room"},"session_epoch":2,"lease_seconds":60,
                "config":{"runtime":"codex","model":"primary","synthetic_case":"limit",
                    "fallback":{"harness":"antigravity","model":"side","synthetic_case":"acp-held-limit"}}}})
        }
        "attempts/live/started" => {
            r.opened += 1;
            json!({"started":true})
        }
        "attempts/live/thread" => {
            r.receipts.push(key.to_owned());
            json!({"accepted":true})
        }
        "attempts/live/renew" => json!({"lease_seconds":60}),
        "attempts/live/inputs" => json!({"messages":[]}),
        "attempts/live/events" => {
            for row in body["events"].as_array().unwrap() {
                r.rows += 1;
                assert_eq!(row["seq"], r.rows);
                if row["kind"] == "delta" && row["payload"]["text"] == "Synthetic partial" {
                    hub.partial.notify_one();
                }
            }
            json!({"ack_seq":r.rows})
        }
        _ => json!({}),
    };
    Json(reply).into_response()
}

async fn advance(hub: &Hub, step: usize) -> Result<()> {
    hub.record.lock().unwrap().step = step;
    hub.hint.notify_one();
    timeout(Duration::from_secs(5), async {
        while hub.record.lock().unwrap().beat != step {
            hub.pulse.notified().await;
        }
    })
    .await?;
    Ok(())
}

async fn check(initial: bool, change: Option<bool>) -> Result<()> {
    run_case(initial, change, Case::Features).await
}

async fn run_case(initial: bool, change: Option<bool>, case: Case) -> Result<()> {
    let root = tempfile::tempdir()?;
    let tree = if case != Case::Features {
        Some(pushes::prepare(root.path()).await?)
    } else {
        None
    };
    let hub = Arc::new(Hub {
        case,
        initial,
        change,
        record: Mutex::default(),
        hint: Notify::new(),
        pulse: Notify::new(),
        partial: Notify::new(),
        pending: Notify::new(),
        retry: Notify::new(),
    });
    let router = Router::new()
        .route("/api/v2/{*path}", post(post_to_hub))
        .route("/api/v2/runners/desired", get(desired))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(hints))
        .route("/api/v2/runners/me/worktrees", get(pushes::links))
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"url":url,"synthetic":true,"capacity":1}).to_string(),
    )?;
    let launch = || {
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .arg("--config")
            .arg(&config)
            .args(["run", "--once"])
            .kill_on_drop(true)
            .spawn()
    };
    let mut runner = launch()?;
    if case != Case::NoHost {
        timeout(Duration::from_secs(10), hub.partial.notified()).await?;
        advance(&hub, 1).await?;
        assert!(hub.record.lock().unwrap().results.is_empty());
    }
    let publishes = matches!(case, Case::Pushes | Case::ReplayClaim);
    if publishes {
        pushes::publish(tree.as_ref().unwrap(), "first")?;
        pushes::publish(tree.as_ref().unwrap(), "second")?;
    }
    let before = chrono::Utc::now().timestamp();
    if case != Case::NoHost {
        for dir in fs::read_dir(root.path().join("runner-state/work"))? {
            let dir = dir?;
            ensure!(dir.file_type()?.is_dir());
            fs::write(dir.path().join(".finish-synthetic-turn"), b"")?;
        }
    }
    timeout(Duration::from_secs(8), hub.pending.notified()).await?;
    if let Some(path) = &tree {
        pushes::publish(path, "after the saved result")?;
    }
    advance(&hub, 2).await?;
    if case == Case::ReplayClaim {
        // The hub has the completion but the first process can never see
        // the receipt. Startup must deliver the saved observation as is.
        runner.kill().await?;
        runner = launch()?;
    }
    hub.retry.notify_one();
    let status = timeout(Duration::from_secs(12), runner.wait()).await??;
    server.abort();
    ensure!(status.success());
    let r = hub.record.lock().unwrap();
    assert_eq!(r.opened, usize::from(case != Case::NoHost));
    // The source fence is a pre-prompt decision. A later change cannot undo it.
    let source = r
        .receipts
        .iter()
        .filter(|k| k.starts_with("source-"))
        .count();
    if case == Case::Features {
        assert_eq!(source, if initial { 2 } else { 0 });
    }
    assert_eq!(r.results.len(), 2);
    assert_eq!(r.results[0].0, "complete:live");
    assert!(
        r.results[0] == r.results[1],
        "completion key or bytes changed"
    );
    let result: Value = serde_json::from_slice(&r.results[0].1)?;
    if case != Case::Features {
        let enabled = change.unwrap_or(initial) && case != Case::NoHost;
        assert_eq!(r.listings, usize::from(enabled));
        if enabled && publishes {
            assert_eq!(result["pushes"], json!([{"path":"tasks/issue","count":2}]));
        } else {
            assert!(result.get("pushes").is_none());
        }
        return Ok(());
    }
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["limited"], true);
    assert_eq!(result["fallback"], "antigravity");
    assert_eq!(result["last_seq"], r.rows);
    let enabled = change.unwrap_or(initial);
    for key in ["limit_resets_at", "failure", "source_continuation"] {
        assert_eq!(result.get(key).is_some(), enabled, "{key}");
    }
    if enabled {
        assert_eq!(
            result["failure"],
            json!({"kind":"usage_limit","code":"api_error_429","retryable":true,"capacity":false})
        );
        assert_eq!(result["source_continuation"]["runtime"], "antigravity");
        let stamp =
            chrono::DateTime::parse_from_rfc3339(result["limit_resets_at"].as_str().unwrap())?;
        assert!((before + 30..=chrono::Utc::now().timestamp() + 31).contains(&stamp.timestamp()));
    }
    Ok(())
}

#[tokio::test]
async fn a_rollback_during_output_removes_new_completion_fields() -> Result<()> {
    check(true, Some(false)).await
}

#[tokio::test]
async fn support_arriving_during_output_is_used_by_completion() -> Result<()> {
    check(false, Some(true)).await
}

#[tokio::test]
async fn a_transient_desired_failure_preserves_the_accepted_fields() -> Result<()> {
    check(true, None).await
}

mod pushes {
    use super::*;
    use std::path::{Path as FsPath, PathBuf};

    pub(super) async fn prepare(root: &FsPath) -> Result<PathBuf> {
        let store = root.join("runner-state");
        fs::create_dir(&store)?;
        let jobs = runner_rust::jobs::Jobs::new(&store)?;
        let row = json!({"repo":"test/project","task_id":"issue","link_id":"reference",
                         "branch":"topic","files":{"file":"original"}});
        for operation in ["seed", "sync", "add"] {
            jobs.worktree(operation, &row).await?;
        }
        Ok(store.join("jobs/workspace/tasks/issue"))
    }

    pub(super) async fn links(State(hub): State<Shared>) -> Response {
        hub.record.lock().unwrap().listings += 1;
        if hub.case == Case::ReplayClaim {
            return refused();
        }
        let row = json!({"owner":"bot:ops","task_id":"issue","path":"tasks/issue",
                         "repo":"test/project","link_id":"reference","branch":"topic"});
        Json(json!({"worktrees":[row,row]})).into_response()
    }

    pub(super) fn publish(tree: &FsPath, message: &str) -> Result<()> {
        for args in [
            &["commit", "-q", "--allow-empty", "-m", message][..],
            &["push", "-q", "origin", "HEAD:refs/heads/topic"][..],
        ] {
            let result = std::process::Command::new("git")
                .current_dir(tree)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", tree)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_ALLOW_PROTOCOL", "file")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .output()?;
            ensure!(result.status.success(), "fixture Git {} failed", args[0]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn pushes_enabled_during_output_are_frozen_before_the_lost_receipt() -> Result<()> {
        run_case(false, Some(true), Case::Pushes).await
    }

    #[tokio::test]
    async fn pushes_disabled_during_output_stay_absent_on_retry() -> Result<()> {
        run_case(true, Some(false), Case::Pushes).await
    }

    #[tokio::test]
    async fn claimed_pushes_survive_listing_failure_and_restart_without_a_receipt() -> Result<()> {
        run_case(true, Some(true), Case::ReplayClaim).await
    }

    #[tokio::test]
    async fn a_late_push_cannot_change_an_empty_report() -> Result<()> {
        run_case(true, Some(true), Case::Empty).await
    }

    #[tokio::test]
    async fn no_provider_means_no_push_lookup() -> Result<()> {
        run_case(true, Some(true), Case::NoHost).await
    }
}
