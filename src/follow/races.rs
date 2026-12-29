use super::*;
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;

struct Lab {
    dir: TempDir,
    config: Config,
    hub: Hub,
    desired: Arc<Mutex<Value>>,
    reply: Arc<Mutex<(StatusCode, Json<Value>)>>,
    posted: Arc<Mutex<Vec<Value>>>,
}

impl Lab {
    async fn new(settings: Value, launch: StatusCode) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json");
        state::write(
            &path,
            &json!({"url":url,"synthetic":true,"integrations":{"follow":settings}}),
        )?;
        let desired = Arc::new(Mutex::new(json!({
            "version":"2.0.0", "features":{"runner_drain":true}
        })));
        let reply = Arc::new(Mutex::new((StatusCode::OK, Json(json!({"state":"idle"})))));
        let posted = Arc::new(Mutex::new(Vec::new()));
        let offer = desired.clone();
        let sidecar = reply.clone();
        let log = posted.clone();
        let routes = Router::new()
            .route(
                "/api/v2/runners/desired",
                get(move || async move { Json(offer.lock().unwrap().clone()) }),
            )
            .route(
                "/api/v2/synthetic/update/status",
                get(move || async move { sidecar.lock().unwrap().clone() }),
            )
            .route(
                "/api/v2/synthetic/update",
                post(move |Json(body): Json<Value>| async move {
                    log.lock().unwrap().push(body);
                    (launch, Json(json!({"accepted":launch.is_success()})))
                }),
            );
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        Ok(Self {
            dir,
            config: Config::open(&path)?,
            hub: Hub::new(&url)?,
            desired,
            reply,
            posted,
        })
    }

    fn hold(&self) -> PathBuf {
        self.dir.path().join("docker-update-hold.json")
    }

    fn report(&self, state: &str, target: &str) {
        *self.reply.lock().unwrap() = (
            StatusCode::OK,
            Json(json!({"state":state,"to":target,"message":"fixture"})),
        );
    }
}

fn closed(policy: &mut Policy) -> Result<()> {
    assert!(policy.draining() && policy.blocks_turns());
    assert!(!policy.allow_claim(true)? && !policy.allow_claim(false)?);
    Ok(())
}

#[tokio::test]
async fn late_checks_preserve_launch_and_reinstate_a_lost_restart() -> Result<()> {
    for code in [
        StatusCode::OK,
        StatusCode::CONFLICT,
        StatusCode::BAD_GATEWAY,
    ] {
        let lab = Lab::new(json!({"kind":"docker"}), code).await?;
        let mut policy = Policy::new(&lab.config)?;
        policy.poll(&lab.hub).await?;
        let prior = policy.revision;
        assert!(!policy.allow_claim(false)?);
        let accepted = policy.launch(&lab.hub).await?;
        assert_eq!(accepted, code != StatusCode::BAD_GATEWAY);
        assert_eq!(*lab.posted.lock().unwrap(), [json!({"release":"2.0.0"})]);
        let idle = Reply::Status(json!({"state":"idle"}));
        policy.decide(prior, "2.0.0", idle)?;
        if code == StatusCode::BAD_GATEWAY {
            assert!(policy.allow_claim(false)?);
            assert_eq!(policy.status.state, "failed");
            assert!(policy.status.error.contains("502"));
            let restart = Reply::Status(json!({"state":"restarting","to":"v2.0.0"}));
            policy.decide(prior, "2.0.0", restart)?;
            assert_eq!(state::read::<Value>(&lab.hold())?["to"], "v2.0.0");
            let healthy = Reply::Status(json!({"state":"healthy","to":"v2.0.0"}));
            policy.decide(prior, "2.0.0", healthy)?;
            assert!(lab.hold().is_file());
        }
        assert_eq!(policy.status.state, "updating");
        closed(&mut policy)?;
        assert!(!policy.launch(&lab.hub).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_timeout_cannot_cancel_a_newer_drain_or_launch() -> Result<()> {
    let lab = Lab::new(json!({"drain_timeout_seconds":600}), StatusCode::OK).await?;
    let mut policy = Policy::new(&lab.config)?;
    policy.poll(&lab.hub).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(600)).await;
    let old = policy.revision;
    policy.hint("3.0.0")?;
    assert!(!policy.timeout(old)?);
    assert!(policy.draining() && !policy.path.exists());
    let current = policy.revision;
    assert!(!policy.allow_claim(false)?);
    assert!(!policy.timeout(current)?);
    tokio::time::resume();
    assert!(policy.launch(&lab.hub).await?);
    assert_eq!(*lab.posted.lock().unwrap(), [json!({"release":"3.0.0"})]);
    Ok(())
}

#[tokio::test]
async fn main_check_delays_idle_launch_and_docker_skips_busy_timeout() -> Result<()> {
    let settings = json!({"kind":"docker","drain_timeout_seconds":1});
    let lab = Lab::new(settings, StatusCode::OK).await?;
    let mut policy = Policy::new(&lab.config)?;
    lab.desired.lock().unwrap()["main_busy"] = json!(true);
    policy.poll(&lab.hub).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(7200)).await;
    closed(&mut policy)?;
    assert!(!policy.launch(&lab.hub).await?);
    assert!(lab.posted.lock().unwrap().is_empty());
    tokio::time::resume();
    lab.desired.lock().unwrap()["main_busy"] = json!(false);
    policy.poll(&lab.hub).await?;
    assert!(!policy.allow_claim(false)?);
    assert!(policy.launch(&lab.hub).await?);
    Ok(())
}

#[tokio::test]
async fn only_the_named_outcome_ends_a_hold_across_restart() -> Result<()> {
    for outcome in ["healthy", "rolled_back", "failed"] {
        let settings = json!({"kind":"docker","pinned":true,"release":"2.0.0"});
        let lab = Lab::new(settings, StatusCode::OK).await?;
        let mut policy = Policy::new(&lab.config)?;
        lab.report("uncertain", "v2.0.0");
        policy.poll(&lab.hub).await?;
        let mut fields = json!({});
        policy.fields(&mut fields);
        assert_eq!(fields["kind"], "docker");
        assert_eq!(fields["update"]["error"], "fixture");
        closed(&mut policy)?;
        drop(policy);
        let mut restarted = Policy::new(&lab.config)?;
        closed(&mut restarted)?;
        restarted.hint("3.0.0")?;
        closed(&mut restarted)?;
        for (state, tag) in [("idle", ""), ("healthy", "v1.0.0"), (outcome, "2.0.0")] {
            lab.report(state, tag);
            restarted.poll(&lab.hub).await?;
            closed(&mut restarted)?;
        }
        lab.report(outcome, "v2.0.0");
        restarted.poll(&lab.hub).await?;
        assert!(!lab.hold().exists() && restarted.allow_claim(false)?);
    }
    Ok(())
}

#[tokio::test]
async fn failed_save_retries_and_bad_or_unremovable_holds_stay_closed() -> Result<()> {
    let lab = Lab::new(json!({"kind":"docker"}), StatusCode::OK).await?;
    let mut policy = Policy::new(&lab.config)?;
    fs::create_dir(lab.hold())?;
    lab.report("uncertain", "v2.0.0");
    policy.poll(&lab.hub).await?;
    assert!(policy.status.error.contains("could not save"));
    closed(&mut policy)?;
    policy.hint("")?;
    assert!(policy.status.error.contains("could not save"));
    lab.report("failed", "v2.0.0");
    policy.poll(&lab.hub).await?;
    assert!(policy.status.error.contains("could not remove"));
    closed(&mut policy)?;
    fs::remove_dir(lab.hold())?;
    policy.hint("")?;
    assert!(lab.hold().is_file());
    let mut restarted = Policy::new(&lab.config)?;
    closed(&mut restarted)?;
    restarted.poll(&lab.hub).await?;
    assert!(!lab.hold().exists() && restarted.allow_claim(false)?);
    for malformed in ["{", "{}", r#"{"to":""}"#] {
        fs::write(lab.hold(), malformed)?;
        let mut fresh = Policy::new(&lab.config)?;
        fresh.poll(&lab.hub).await?;
        assert!(fresh.status.error.contains("cannot be read"));
        closed(&mut fresh)?;
        fs::remove_file(lab.hold())?;
        fresh.poll(&lab.hub).await?;
        assert!(fresh.allow_claim(false)?);
    }
    Ok(())
}

#[tokio::test]
async fn no_hold_keeps_claims_open_on_unavailable_or_failed_sidecar() -> Result<()> {
    let settings = json!({"kind":"docker","disk_free":40});
    let mut lab = Lab::new(settings, StatusCode::OK).await?;
    let mut policy = Policy::new(&lab.config)?;
    policy.hint("2.0.0")?;
    assert!(policy.allow_claim(false)?);
    assert!(policy.status.error.contains("did not answer"));
    lab.reply.lock().unwrap().0 = StatusCode::SERVICE_UNAVAILABLE;
    policy.poll(&lab.hub).await?;
    assert!(policy.status.error.contains("503"));
    for state in ["healthy", "rolled_back", "failed"] {
        lab.report(state, "v2.0.0");
        policy.poll(&lab.hub).await?;
        assert!(policy.allow_claim(true)? && policy.allow_claim(false)?);
        assert!(!policy.launch(&lab.hub).await?);
    }
    lab.report("pulling", "v2.0.0");
    policy.poll(&lab.hub).await?;
    closed(&mut policy)?;
    assert!(!lab.hold().exists());
    let disk = json!({"state":"failed","to":"2.0.0","message":"disk full","disk_free":30});
    *lab.reply.lock().unwrap() = (StatusCode::OK, Json(disk));
    policy.poll(&lab.hub).await?;
    assert!(policy.draining());
    assert_eq!(policy.status.state, "waiting");
    lab.config.integrations["follow"]["sidecar"] = json!(false);
    let mut missing = Policy::new(&lab.config)?;
    missing.poll(&lab.hub).await?;
    assert_eq!(missing.status.state, "blocked");
    assert!(missing.allow_claim(false)?);
    state::write(&lab.hold(), &json!({"to":"v2.0.0"}))?;
    missing.poll(&lab.hub).await?;
    closed(&mut missing)?;
    Ok(())
}

#[tokio::test]
async fn malformed_native_status_and_probe_failures_defer_without_starving_work() -> Result<()> {
    let mut lab = Lab::new(json!({}), StatusCode::OK).await?;
    let mut policy = Policy::new(&lab.config)?;
    for text in ["{", "[]", "false", r#"{"at":{}}"#] {
        fs::write(&policy.path, text)?;
        policy.hint("2.0.0")?;
        assert!(policy.allow_claim(false)?);
        let saved: Value = state::read(&policy.path)?;
        assert_eq!(saved["deferrals"], 1);
        assert_eq!(saved["deferral_cause"], "unreadable update status");
        policy.hint("2.0.0")?;
        assert_eq!(state::read::<Value>(&policy.path)?, saved);
    }
    fs::remove_file(&policy.path)?;
    fs::create_dir(&policy.path)?;
    policy.hint("3.0.0")?;
    assert!(policy.status.error.contains("not saved"));
    let retry = policy.status.not_before;
    policy.hint("3.0.0")?;
    assert!(policy.allow_claim(false)?);
    assert_eq!(policy.status.not_before, retry);
    fs::remove_dir(&policy.path)?;
    lab.config.integrations["follow"]["updater_check_error"] = json!(true);
    let mut broken = Policy::new(&lab.config)?;
    tokio::time::pause();
    for (attempt, delay) in [(1, 120), (2, 300), (3, 900)] {
        broken.hint("2.0.0")?;
        assert_eq!(broken.status.deferrals, attempt);
        assert!(broken.allow_claim(true)? && broken.allow_claim(false)?);
        tokio::time::advance(Duration::from_secs(delay - 1)).await;
        broken.hint("2.0.0")?;
        assert_eq!(broken.status.deferrals, attempt);
        tokio::time::advance(Duration::from_secs(2)).await;
    }
    assert_eq!(broken.status.state, "blocked");
    assert!(lab.posted.lock().unwrap().is_empty());
    Ok(())
}
