use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use runner_rust::{
    follow::{Policy, behind},
    hub::Hub,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::time::{advance, pause, resume};

struct Fixture {
    _dir: TempDir,
    config: Config,
    hub: Hub,
    desired: Arc<Mutex<(StatusCode, Json<Value>)>>,
    launches: Arc<Mutex<Vec<Value>>>,
    reply: Arc<Mutex<Value>>,
}

impl Fixture {
    async fn new(settings: Value) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json");
        state::write(
            &path,
            &json!({"synthetic":true,"url":url,"integrations":{"follow":settings}}),
        )?;
        let desired = Arc::new(Mutex::new((StatusCode::OK, Json(json!({})))));
        let reply = Arc::new(Mutex::new(json!({"accepted":true})));
        let launches = Arc::new(Mutex::new(Vec::new()));
        let answer = desired.clone();
        let outcome = reply.clone();
        let record = launches.clone();
        let routes = Router::new()
            .route(
                "/api/v2/runners/desired",
                get(move || async move { answer.lock().unwrap().clone() }),
            )
            .route(
                "/api/v2/synthetic/update",
                post(move |Json(body): Json<Value>| async move {
                    record.lock().unwrap().push(body);
                    Json(outcome.lock().unwrap().clone())
                }),
            );
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        Ok(Self {
            _dir: dir,
            config: Config::open(&path)?,
            hub: Hub::new(&url)?,
            desired,
            launches,
            reply,
        })
    }

    fn offer(&self, status: StatusCode, desired: Value) {
        *self.desired.lock().unwrap() = (status, Json(desired));
    }

    fn status(&self) -> PathBuf {
        self.config.root().join("update-status.json")
    }
}

fn fields(policy: &Policy) -> Value {
    let mut body = json!({});
    policy.fields(&mut body);
    body
}

#[test]
fn release_order_handles_numeric_preview_segments_and_unknown_builds() {
    let tags = [
        "dev",
        "0.9.9",
        "1.0.0-alpha",
        "1.0.0-alpha.2",
        "1.0.0-alpha.10",
        "1.0.0-alpha.beta",
        "1.0.0-rc.1",
        "v1.0.0",
        "1.0.1",
        "1.10.0",
    ];
    for (i, have) in tags.iter().enumerate() {
        for (j, want) in tags.iter().enumerate() {
            assert_eq!(behind(have, want), i < j, "{have} to {want}");
        }
    }
    assert!(!behind("1.2.3", " v01.02.03 "));
    for invalid in ["", "next", "1", "+1.2.3", "1.2.3-", "1.2.3+build", "１.2.3"] {
        assert!(!behind("dev", invalid));
    }
}

#[tokio::test]
async fn desired_poll_negotiates_reporting_preserves_blips_and_forgets_old_servers() -> Result<()> {
    let commit = "a".repeat(40);
    let f = Fixture::new(json!({"commit":commit,"entry":"runner","release":"v1.2.0"})).await?;
    let mut policy = Policy::new(&f.config)?;
    assert_eq!(fields(&policy), json!({}));
    f.offer(
        StatusCode::OK,
        json!({"version":"1.3.0","features":{"runner_commit":true,"runner_entry":true,"runner_drain":true}}),
    );
    assert!(policy.poll(&f.hub).await?.is_some());
    let report = fields(&policy);
    assert_eq!(report["release"], "1.2.0");
    assert_eq!(report["commit"], commit);
    assert_eq!(report["entry"], "runner");
    assert_eq!(report["update"]["state"], "waiting");
    assert!(!policy.allow_claim(true)?);
    f.offer(StatusCode::BAD_GATEWAY, json!({}));
    assert!(policy.poll(&f.hub).await?.is_none());
    assert_eq!(fields(&policy), report);
    for status in [StatusCode::NOT_FOUND, StatusCode::METHOD_NOT_ALLOWED] {
        f.offer(status, json!({}));
        assert!(policy.poll(&f.hub).await?.is_none());
        assert_eq!(fields(&policy), json!({}));
        assert!(policy.allow_claim(false)?);
        policy.hint("2.0.0")?;
        assert!(policy.draining());
    }
    f.offer(StatusCode::OK, json!({}));
    policy.poll(&f.hub).await?;
    assert_eq!(fields(&policy)["update"]["target"], "2.0.0");
    f.offer(StatusCode::OK, json!({"version":""}));
    policy.poll(&f.hub).await?;
    let empty = fields(&policy);
    assert!(empty.get("commit").is_none() && empty.get("entry").is_none());
    assert_eq!(
        empty["update"],
        json!({"state":"idle","error":"","target":""})
    );
    for target in ["dev", "1.2.0", "1.1.0", "invalid"] {
        policy.hint(target)?;
        assert!(policy.allow_claim(false)?);
        assert!(!policy.launch(&f.hub).await?);
    }
    policy.hint("1.2.1")?;
    assert!(!policy.allow_claim(false)?);
    policy.hint("1.2.2")?;
    assert!(policy.launch(&f.hub).await?);
    assert!(!policy.launch(&f.hub).await?);
    assert_eq!(*f.launches.lock().unwrap(), [json!({"release":"1.2.1"})]);
    Ok(())
}

#[tokio::test]
async fn inert_settings_leave_work_open_and_need_no_status_file() -> Result<()> {
    for (settings, state) in [
        (json!({"pinned":true}), "pinned"),
        (json!({"self_update":false}), "pinned"),
        (json!({"supervised":false}), "blocked"),
    ] {
        let f = Fixture::new(settings).await?;
        let mut policy = Policy::new(&f.config)?;
        policy.hint("9.0.0")?;
        assert_eq!(fields(&policy)["update"]["state"], state);
        assert!(policy.allow_claim(false)?);
        assert!(!policy.launch(&f.hub).await?);
        assert!(!f.status().exists());
    }
    Ok(())
}

#[tokio::test]
async fn pinned_status_matrix_covers_retry_and_claim_decisions() -> Result<()> {
    let Some(root) = std::env::var_os("REFERENCE") else {
        ensure!(std::env::var_os("CI").is_none(), "missing status fixture");
        return Ok(());
    };
    let fixture =
        PathBuf::from(root).join("runner_support/tests/fixtures/update-status-cases.json");
    let cases: Vec<Value> = state::read(&fixture)?;
    assert_eq!(cases.len(), 18);
    let f = Fixture::new(json!({})).await?;
    let mut policy = Policy::new(&f.config)?;
    f.offer(StatusCode::OK, json!({"features":{"runner_drain":true}}));
    policy.poll(&f.hub).await?;
    pause();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64() + 22000.0;
    advance(Duration::from_secs(22000)).await;
    for case in cases {
        policy.hint("")?;
        assert!(policy.allow_claim(false)?);
        let mut status = json!({
            "state":case["state"],"error":"fixture","target":"2.0.0",
            "at":now - case["age"].as_f64().unwrap()
        });
        if let Some(secs) = case["retry_in"].as_f64() {
            status["not_before"] = json!(now + secs);
        }
        state::write(&f.status(), &status)?;
        policy.hint("2.0.0")?;
        let due = case["rust_due"] == true;
        let holds = due || case["state"] == "updating";
        assert_eq!(policy.draining(), holds, "{case}");
        assert_eq!(policy.allow_claim(true)?, !holds, "{case}");
        let report = &fields(&policy)["update"];
        if due {
            assert_eq!(report["state"], "waiting", "{case}");
        } else {
            assert_eq!(report["state"], case["state"], "{case}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn old_and_modern_claim_windows_timeout_only_when_configured() -> Result<()> {
    for (modern, planned, cap) in [
        (false, false, 1),
        (true, false, 1),
        (true, true, 1),
        (true, false, 0),
    ] {
        let f = Fixture::new(json!({"drain_timeout_seconds":cap})).await?;
        let mut policy = Policy::new(&f.config)?;
        f.offer(
            StatusCode::OK,
            json!({"version":"2.0.0","features":{"runner_drain":modern,"planned_drain":planned}}),
        );
        policy.poll(&f.hub).await?;
        pause();
        assert_eq!(policy.blocks_turns(), modern);
        assert_eq!(policy.allow_claim(true)?, !modern);
        if !modern {
            advance(Duration::from_secs(1200)).await;
            assert!(policy.blocks_turns());
            assert!(!policy.allow_claim(true)?);
        }
        advance(Duration::from_secs(600)).await;
        policy.hint("2.0.0")?;
        if planned || cap == 0 {
            advance(Duration::from_secs(21600)).await;
            assert!(!policy.allow_claim(true)?);
            assert!(!f.status().exists());
        } else {
            assert!(policy.allow_claim(true)?);
            assert!(!policy.draining());
            let mut restarted = Policy::new(&f.config)?;
            restarted.hint("2.0.0")?;
            assert!(restarted.allow_claim(false)?);
            for delay in [120, 300, 900, 1800, 3600, 3600] {
                let saved: Value = state::read(&f.status())?;
                assert_eq!(saved["cause_count"], 0);
                assert_eq!(saved["state"], "idle");
                let elapsed = saved["not_before"].as_f64().unwrap() - saved["at"].as_f64().unwrap();
                assert!((elapsed - delay as f64).abs() < 0.001);
                advance(Duration::from_secs(delay + 1)).await;
                policy.hint("2.0.0")?;
                assert!(policy.draining());
                advance(Duration::from_secs(1800)).await;
                assert!(policy.allow_claim(true)?);
            }
            policy.hint("2.0.1")?;
            advance(Duration::from_secs(1800)).await;
            assert!(policy.allow_claim(true)?);
            assert_eq!(state::read::<Value>(&f.status())?["deferrals"], 1);
        }
        resume();
    }
    Ok(())
}

#[tokio::test]
async fn repeated_launch_refusals_escalate_and_quiet_a_busy_loop() -> Result<()> {
    let f = Fixture::new(json!({})).await?;
    *f.reply.lock().unwrap() = json!({"accepted":false,"error":"busy   fixture"});
    let mut policy = Policy::new(&f.config)?;
    for (delay, state) in [(120, "idle"), (300, "idle"), (900, "blocked")] {
        policy.hint("1.2.3")?;
        assert!(!policy.allow_claim(false)?);
        assert!(!policy.launch(&f.hub).await?);
        let update = &fields(&policy)["update"];
        assert_eq!(update["state"], state);
        assert!(update["error"].as_str().unwrap().contains("busy fixture"));
        pause();
        advance(Duration::from_secs(delay - 1)).await;
        policy.hint("1.2.3")?;
        assert!(policy.allow_claim(false)?);
        advance(Duration::from_secs(1)).await;
        resume();
    }
    assert_eq!(f.launches.lock().unwrap().len(), 3);
    Ok(())
}

#[tokio::test]
async fn failed_rollback_and_interrupted_updates_obey_retry_boundaries() -> Result<()> {
    for state in ["failed", "rolled_back"] {
        let f = Fixture::new(json!({})).await?;
        *f.reply.lock().unwrap() = json!({"state":state,"error":"fixture"});
        let mut policy = Policy::new(&f.config)?;
        policy.hint("1.2.3")?;
        assert!(!policy.allow_claim(false)?);
        assert!(!policy.launch(&f.hub).await?);
        let mut restarted = Policy::new(&f.config)?;
        restarted.hint("1.2.3")?;
        assert!(restarted.allow_claim(false)?);
        assert_eq!(fields(&restarted)["update"]["state"], state);
        pause();
        advance(Duration::from_secs(21600)).await;
        restarted.hint("1.2.3")?;
        assert!(restarted.draining());
        resume();
    }
    let f = Fixture::new(json!({})).await?;
    let mut policy = Policy::new(&f.config)?;
    let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
    state::write(
        &f.status(),
        &json!({"state":"updating","target":"1.2.3","at":at}),
    )?;
    policy.hint("1.2.3")?;
    assert!(!policy.allow_claim(false)?);
    assert!(!policy.launch(&f.hub).await?);
    pause();
    advance(Duration::from_secs(901)).await;
    policy.hint("1.2.3")?;
    assert!(policy.allow_claim(false)?);
    assert_eq!(state::read::<Value>(&f.status())?["state"], "failed");
    Ok(())
}

#[tokio::test]
async fn synthetic_liveness_and_repair_evidence_are_target_specific() -> Result<()> {
    let f = Fixture::new(json!({
        "launcher":"new","lock_cleared":true,"disk_free":100,"checkout_clean":true
    }))
    .await?;
    let mut policy = Policy::new(&f.config)?;
    state::write(
        &f.status(),
        &json!({"target":"1.1.1","updater_running":true,"at":1}),
    )?;
    policy.hint("2.0.0")?;
    assert_eq!(fields(&policy)["update"]["state"], "updating");
    assert!(!policy.allow_claim(false)?);
    assert!(!policy.launch(&f.hub).await?);

    let launch = "could not start the update: fixture";
    for (mut status, retry) in [
        (json!({"disk_free":101}), false),
        (json!({"disk_free":100}), false),
        (json!({"disk_free":99}), true),
        (json!({"git_lock":true}), true),
        (json!({"error":launch,"launcher":"old"}), true),
        (json!({"error":launch,"launcher":"new"}), false),
        (json!({"error":"unrelated"}), false),
    ] {
        status["state"] = json!("failed");
        status["target"] = json!("2.0.0");
        status["at"] = json!(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64());
        state::write(&f.status(), &status)?;
        policy.hint("2.0.0")?;
        assert_eq!(policy.draining(), retry);
    }
    let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
    let mut refusal = json!({"state":"blocked","at":at,"target":"2.0.0","error":"fixture"});
    state::write(&f.status(), &refusal)?;
    policy.hint("2.0.0")?;
    assert!(!policy.draining());
    refusal["error"] = json!("the checkout has changes");
    state::write(&f.status(), &refusal)?;
    policy.hint("2.0.0")?;
    assert!(policy.draining());
    Ok(())
}
