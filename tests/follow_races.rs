//! Synthetic update interleavings. Each HTTP request waits for the test
//! to supply a reply so no schedule depends on sleeps or task speed.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use runner_rust::{
    follow::{Check, Policy},
    hub::Hub,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, time::Duration};
use tempfile::TempDir;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{advance, pause, resume, timeout},
};

type Response = (StatusCode, Json<Value>);
type Attempt = (Value, oneshot::Sender<Response>);

struct Lab {
    _dir: TempDir,
    config: Config,
    hub: Hub,
    checks: mpsc::UnboundedReceiver<oneshot::Sender<Value>>,
    posts: mpsc::UnboundedReceiver<Attempt>,
}

impl Lab {
    async fn new(settings: Value) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json");
        state::write(
            &path,
            &json!({"url":url,"synthetic":true,"integrations":{"follow":settings}}),
        )?;
        let (ask, checks) = mpsc::unbounded_channel();
        let (send, posts) = mpsc::unbounded_channel();
        let app = Router::new()
            .route(
                "/api/v2/runners/desired",
                get(|| async { Json(json!({"version":"2.0.0","features":{"runner_drain":true}})) }),
            )
            .route(
                "/api/v2/synthetic/update/status",
                get(move || async move {
                    let (tx, rx) = oneshot::channel::<Value>();
                    ask.send(tx).unwrap();
                    Json(rx.await.unwrap())
                }),
            )
            .route(
                "/api/v2/synthetic/update",
                post(move |Json(body): Json<Value>| async move {
                    let (tx, rx) = oneshot::channel::<Response>();
                    send.send((body, tx)).unwrap();
                    rx.await.unwrap()
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            _dir: dir,
            config: Config::open(&path)?,
            hub: Hub::new(&url)?,
            checks,
            posts,
        })
    }

    fn status(&self) -> PathBuf {
        self.config.root().join("update-status.json")
    }

    fn hold(&self) -> PathBuf {
        self.config.root().join("docker-update-hold.json")
    }

    async fn start(
        &mut self,
        policy: &Policy,
        target: &str,
    ) -> Result<(JoinHandle<Check>, oneshot::Sender<Value>)> {
        let check = tokio::spawn(policy.check(&self.hub, target));
        let tx = timeout(Duration::from_secs(5), self.checks.recv())
            .await?
            .context("expected sidecar request")?;
        Ok((check, tx))
    }

    async fn report(&mut self, policy: &mut Policy, target: &str, body: Value) -> Result<()> {
        let (check, tx) = self.start(policy, target).await?;
        tx.send(body).unwrap();
        policy.finish_check(check.await?)
    }

    async fn launch(
        &mut self,
        policy: &mut Policy,
        release: &str,
        response: Response,
        during: Option<Value>,
    ) -> Result<bool> {
        let path = self.status();
        let answer = async {
            let (body, tx) = timeout(Duration::from_secs(5), self.posts.recv())
                .await?
                .context("expected synthetic launch")?;
            assert_eq!(body, json!({"release":release}));
            if let Some(status) = during {
                state::write(&path, &status)?;
            }
            tx.send(response).unwrap();
            Ok(())
        };
        let (accepted, ()) = tokio::try_join!(policy.launch(&self.hub), answer)?;
        Ok(accepted)
    }
}

fn update(policy: &Policy) -> Value {
    let mut body = json!({});
    policy.fields(&mut body);
    body["update"].take()
}

fn held(policy: &mut Policy) -> Result<()> {
    assert!(policy.draining() && policy.blocks_turns());
    assert!(!policy.allow_claim(false)?);
    assert!(!policy.allow_claim(true)?);
    Ok(())
}

#[tokio::test]
async fn delayed_idle_cannot_reopen_an_accepted_launch() -> Result<()> {
    for code in [StatusCode::OK, StatusCode::CONFLICT] {
        let mut lab = Lab::new(json!({"kind":"docker"})).await?;
        let mut policy = Policy::new(&lab.config)?;
        lab.report(&mut policy, "2.0.0", json!({"state":"idle"}))
            .await?;
        let (check, tx) = lab.start(&policy, "2.0.0").await?;
        assert!(!policy.allow_claim(false)?);
        let success = (code, Json(json!({"accepted":code.is_success()})));
        assert!(lab.launch(&mut policy, "2.0.0", success, None).await?);
        tx.send(json!({"state":"idle"})).unwrap();
        policy.finish_check(check.await?)?;
        held(&mut policy)?;
        policy.hint("3.0.0")?;
        assert_eq!(update(&policy)["state"], "updating");
        assert_eq!(update(&policy)["target"], "2.0.0");
        assert!(!policy.launch(&lab.hub).await?);
        assert!(lab.posts.try_recv().is_err());
    }
    Ok(())
}

#[tokio::test]
async fn late_restart_survives_a_lost_reply_and_policy_restart() -> Result<()> {
    let mut lab = Lab::new(json!({"kind":"docker"})).await?;
    let mut policy = Policy::new(&lab.config)?;
    lab.report(&mut policy, "2.0.0", json!({"state":"idle"}))
        .await?;
    let (restart, tx) = lab.start(&policy, "2.0.0").await?;
    let (old, terminal) = lab.start(&policy, "2.0.0").await?;
    assert!(!policy.allow_claim(false)?);
    let lost = (StatusCode::BAD_GATEWAY, Json(json!({})));
    assert!(!lab.launch(&mut policy, "2.0.0", lost, None).await?);
    assert!(policy.allow_claim(false)?);
    tx.send(json!({"state":"restarting","to":"v2.0.0"}))
        .unwrap();
    policy.finish_check(restart.await?)?;
    terminal
        .send(json!({"state":"healthy","to":"v2.0.0"}))
        .unwrap();
    policy.finish_check(old.await?)?;
    held(&mut policy)?;
    assert_eq!(state::read::<Value>(&lab.hold())?["to"], "v2.0.0");

    let (prior, prior_tx) = lab.start(&policy, "").await?;
    drop(policy);
    let mut restored = Policy::new(&lab.config)?;
    held(&mut restored)?;
    prior_tx
        .send(json!({"state":"healthy","to":"v2.0.0"}))
        .unwrap();
    assert!(restored.finish_check(prior.await?).is_err());
    held(&mut restored)?;
    for tag in ["v1.0.0", "2.0.0", "v2.0.0"] {
        let answer = json!({"state":"rolled_back","to":tag});
        lab.report(&mut restored, "", answer).await?;
        assert_eq!(restored.allow_claim(false)?, tag == "v2.0.0");
    }
    assert!(!lab.hold().exists());
    Ok(())
}

#[tokio::test]
async fn queued_terminal_cannot_clear_a_later_restart_on_refusal() -> Result<()> {
    let mut lab = Lab::new(json!({"kind":"docker"})).await?;
    let mut policy = Policy::new(&lab.config)?;
    lab.report(&mut policy, "2.0.0", json!({"state":"idle"}))
        .await?;
    let (check, tx) = lab.start(&policy, "2.0.0").await?;
    assert!(!policy.allow_claim(false)?);
    let terminal = json!({"state":"healthy","to":"v2.0.0"});
    lab.report(&mut policy, "3.0.0", terminal.clone()).await?;
    tx.send(json!({"state":"uncertain","to":"v2.0.0"})).unwrap();
    policy.finish_check(check.await?)?;
    let lost = (StatusCode::BAD_GATEWAY, Json(json!({})));
    assert!(!lab.launch(&mut policy, "2.0.0", lost, None).await?);
    held(&mut policy)?;
    assert_eq!(update(&policy)["target"], "3.0.0");
    assert!(lab.hold().exists());
    lab.report(&mut policy, "3.0.0", terminal).await?;
    assert!(!lab.hold().exists());
    assert_eq!(update(&policy)["state"], "waiting");
    Ok(())
}

#[tokio::test]
async fn replacement_has_its_own_drain_and_stale_checks_cannot_restart_it() -> Result<()> {
    let lab = Lab::new(json!({"drain_timeout_seconds":600})).await?;
    let mut policy = Policy::new(&lab.config)?;
    policy.poll(&lab.hub).await?;
    pause();
    advance(Duration::from_secs(601)).await;
    let old = policy.check(&lab.hub, "2.0.0").await;
    policy.hint("3.0.0")?;
    policy.finish_check(old)?;
    assert!(!policy.allow_claim(true)?);
    assert!(!lab.status().exists());
    advance(Duration::from_secs(599)).await;
    policy.hint("3.0.0")?;
    assert!(!policy.allow_claim(true)?);
    let before_timeout = policy.check(&lab.hub, "3.0.0").await;
    advance(Duration::from_secs(1)).await;
    assert!(policy.allow_claim(true)?);
    policy.finish_check(before_timeout)?;
    assert!(policy.allow_claim(false)? && !policy.draining());
    let saved: Value = state::read(&lab.status())?;
    assert_eq!(saved["target"], "3.0.0");
    assert_eq!(saved["deferrals"], 1);
    resume();
    Ok(())
}

#[tokio::test]
async fn refusal_preserves_latest_replacement_and_original_cooldown() -> Result<()> {
    let mut lab = Lab::new(json!({})).await?;
    let mut policy = Policy::new(&lab.config)?;
    policy.poll(&lab.hub).await?;
    assert!(!policy.allow_claim(false)?);
    policy.hint("3.0.0")?;
    policy.hint("4.0.0")?;
    let refusal = (
        StatusCode::OK,
        Json(json!({"state":"failed","error":"fixture"})),
    );
    assert!(!lab.launch(&mut policy, "2.0.0", refusal, None).await?);
    assert_eq!(update(&policy)["target"], "4.0.0");
    assert_eq!(update(&policy)["state"], "waiting");
    assert!(!policy.allow_claim(true)?);
    assert_eq!(state::read::<Value>(&lab.status())?["target"], "2.0.0");
    let mut restarted = Policy::new(&lab.config)?;
    restarted.hint("2.0.0")?;
    assert!(restarted.allow_claim(false)?);

    assert!(!policy.allow_claim(false)?);
    let accept = (StatusCode::OK, Json(json!({"accepted":true})));
    assert!(lab.launch(&mut policy, "4.0.0", accept, None).await?);
    held(&mut policy)
}

#[tokio::test]
async fn failed_post_cannot_erase_a_live_replacement_status() -> Result<()> {
    let mut lab = Lab::new(json!({})).await?;
    let mut policy = Policy::new(&lab.config)?;
    policy.poll(&lab.hub).await?;
    assert!(!policy.allow_claim(false)?);
    policy.hint("3.0.0")?;
    let durable = json!({"target":"3.0.0","state":"updating","updater_running":true,"at":1});
    let lost = (StatusCode::BAD_GATEWAY, Json(json!({})));
    let accepted = lab
        .launch(&mut policy, "2.0.0", lost, Some(durable.clone()))
        .await?;
    assert!(!accepted);
    held(&mut policy)?;
    assert_eq!(state::read::<Value>(&lab.status())?, durable);
    let mut restored = Policy::new(&lab.config)?;
    held(&mut restored)?;
    restored.hint("4.0.0")?;
    held(&mut restored)?;
    fs::remove_file(lab.status())?;
    restored.hint("4.0.0")?;
    assert_eq!(update(&restored)["state"], "waiting");
    Ok(())
}

#[tokio::test]
async fn idle_rechecks_saved_holds_before_posting() -> Result<()> {
    for docker in [false, true] {
        let kind = if docker { "docker" } else { "linux" };
        let mut lab = Lab::new(json!({"kind":kind})).await?;
        let mut policy = Policy::new(&lab.config)?;
        if docker {
            lab.report(&mut policy, "2.0.0", json!({"state":"idle"}))
                .await?;
            state::write(&lab.hold(), &json!({"to":"v1.0.0"}))?;
        } else {
            policy.poll(&lab.hub).await?;
            state::write(&lab.status(), &json!({"updater_running":true}))?;
        }
        assert!(!policy.allow_claim(false)?);
        assert_eq!(update(&policy)["state"], "updating");
        held(&mut policy)?;
        assert!(!policy.launch(&lab.hub).await?);
        assert!(lab.posts.try_recv().is_err());
    }
    Ok(())
}

#[tokio::test]
async fn unwritable_deferral_retains_the_retry_deadline_until_repaired() -> Result<()> {
    let lab = Lab::new(json!({"drain_timeout_seconds":600})).await?;
    let mut policy = Policy::new(&lab.config)?;
    policy.poll(&lab.hub).await?;
    fs::create_dir(lab.status())?;
    pause();
    advance(Duration::from_secs(601)).await;
    assert!(policy.allow_claim(true)?);
    assert!(
        update(&policy)["error"]
            .as_str()
            .unwrap()
            .contains("not saved")
    );
    fs::remove_dir(lab.status())?;
    advance(Duration::from_secs(100)).await;
    policy.hint("2.0.0")?;
    assert!(policy.allow_claim(false)?);
    let saved: Value = state::read(&lab.status())?;
    assert_eq!(saved["deferrals"], 1);
    assert!(!saved["error"].as_str().unwrap().contains("not saved"));
    advance(Duration::from_secs(21)).await;
    policy.hint("2.0.0")?;
    assert!(policy.draining());
    resume();
    Ok(())
}
