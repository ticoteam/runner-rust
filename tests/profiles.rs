use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::{
    accounts::Accounts,
    hub::Hub,
    profiles::Logins,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

#[derive(Default)]
struct Script {
    rows: Vec<Value>,
    replies: VecDeque<(StatusCode, Value)>,
    sent: Vec<Value>,
}

type Shared = Arc<Mutex<Script>>;

async fn receive(
    State(state): State<Shared>,
    Path((id, op)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut script = state.lock().unwrap();
    let key = headers["idempotency-key"].to_str().unwrap();
    script
        .sent
        .push(json!({"id":id,"op":op,"body":body,"key":key}));
    let (status, reply) = script
        .replies
        .pop_front()
        .unwrap_or_else(|| (StatusCode::OK, json!({"state":body["state"]})));
    (status, Json(reply))
}

struct Fixture {
    _dir: TempDir,
    cfg: Config,
    hub: Hub,
    state: Shared,
    relay: Logins,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new() -> Result<Self> {
        let state = Shared::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .route(
                "/api/v2/runner-logins",
                get(|State(s): State<Shared>| async move {
                    Json(json!({"logins":s.lock().unwrap().rows}))
                }),
            )
            .route("/api/v2/runner-logins/{id}/{op}", post(receive))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("runner.json");
        state::write(
            &path,
            &json!({
                "synthetic":true, "url":url, "screen":true,
                "profiles":{
                    "work":{"dir":"profiles/work","runtimes":{"codex":true,"claude":true}},
                    "home":{"dir":"profiles/home","share_operator":true}
                },
                "bot_profiles":{"a":"work", "b":"home"},
                "integrations":{"profile_logins":true,"untouched":[7],
                    "accounts":{"sources":{"codex":{"shared":true}}}}
            }),
        )?;
        Ok(Self {
            _dir: dir,
            cfg: Config::open(&path)?,
            hub: Hub::new(&url)?,
            state,
            relay: Logins::default(),
            server,
        })
    }

    async fn poll(&mut self, rows: Vec<Value>) -> Result<bool> {
        self.state.lock().unwrap().rows = rows;
        self.relay.poll(&self.cfg, &self.hub).await
    }

    fn reply(&self, status: StatusCode, state: &str) {
        self.state
            .lock()
            .unwrap()
            .replies
            .push_back((status, json!({"state":state})));
    }

    fn sent(&self) -> Vec<Value> {
        self.state.lock().unwrap().sent.clone()
    }

    fn read(&self) -> Result<Config> {
        Config::open(&self.cfg.path)
    }
}

#[tokio::test]
async fn virtual_registration_migrates_on_save_and_rejects_ambiguous_metadata() -> Result<()> {
    let f = Fixture::new().await?;
    let original: Value = state::read(&f.cfg.path)?;
    assert_eq!(original["bot_profiles"]["a"], "work");
    assert_eq!(
        Accounts::new(&f.cfg)?
            .choose(&json!({"bot":"a"}), &json!({"runtime":"codex"}))?
            .profile,
        "work"
    );
    f.cfg.save()?;
    let saved: Value = state::read(&f.cfg.path)?;
    assert!(saved.get("bot_profiles").is_none());
    assert_eq!(
        saved["integrations"]["accounts"]["bot_profiles"],
        original["bot_profiles"]
    );
    assert_eq!(saved["integrations"]["untouched"], json!([7]));
    assert_eq!(saved["screen"], true);
    assert_eq!(f.read()?.profiles, f.cfg.profiles);
    assert_eq!(fs::read_dir(f.cfg.root())?.count(), 1);
    for dir in ["../work", "profiles/other", "profiles/work/extra"] {
        let mut invalid = original.clone();
        invalid["profiles"]["work"]["dir"] = json!(dir);
        state::write(&f.cfg.path, &invalid)?;
        assert!(f.read().is_err());
    }
    let mut conflict = original;
    conflict["integrations"]["accounts"]["bot_profiles"]["a"] = json!("home");
    state::write(&f.cfg.path, &conflict)?;
    assert!(f.read().is_err());
    Ok(())
}

#[tokio::test]
async fn confirmed_remove_retains_other_tools_then_unlists_and_cleans_assignments() -> Result<()> {
    let mut f = Fixture::new().await?;
    let first = json!({"id":"r1","kind":"remove","profile":"work","runtime":"codex"});
    let second = json!({"id":"r2","kind":"remove","profile":"work","runtime":"claude"});
    let before = fs::read(&f.cfg.path)?;
    f.reply(StatusCode::OK, "cancelled");
    assert!(!f.poll(vec![first.clone()]).await?);
    assert_eq!(fs::read(&f.cfg.path)?, before);
    assert_eq!(f.sent().len(), 1);
    assert!(!f.poll(vec![]).await?);
    assert!(f.poll(vec![second.clone(), first]).await?);
    let after_one = f.read()?;
    assert!(!after_one.profiles["work"].runtimes["codex"]);
    assert!(after_one.profiles["work"].runtimes["claude"]);
    assert_eq!(
        after_one.integrations["accounts"]["bot_profiles"]["a"],
        "work"
    );
    assert_eq!(f.sent().last().unwrap()["body"]["state"], "failed");
    assert!(!f.poll(vec![]).await?);
    assert!(f.poll(vec![second]).await?);
    let removed = f.read()?;
    assert!(!removed.profiles.contains_key("work"));
    assert_eq!(
        removed.integrations["accounts"]["bot_profiles"],
        json!({"b":"home"})
    );
    assert!(removed.profiles.contains_key("home"));
    assert_eq!(removed.integrations["untouched"], json!([7]));
    Ok(())
}

#[tokio::test]
async fn refused_or_unverified_actions_do_not_mutate_or_echo_input() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.cfg.default_profile = Some("work".into());
    f.cfg.save()?;
    let before = fs::read(&f.cfg.path)?;
    let rows = vec![
        json!({"id":"a","kind":"remove","profile":"work","runtime":"codex"}),
        json!({"id":"b","kind":"sign_out","profile":"home","runtime":"codex"}),
        json!({"id":"c","profile":"work","runtime":"claude"}),
        json!({"id":"d","kind":"switch","runtime":"antigravity"}),
        json!({"id":"e","kind":"remove","profile":"missing","runtime":"codex"}),
        json!({"id":"f","kind":"sign_in","runtime":"pi"}),
        json!({"id":"g","kind":"sign_out","runtime":"claude","synthetic_status":"signed_in"}),
        json!({"id":"h","kind":"future","runtime":"codex","code":"fixture-no-echo"}),
        json!({"id":"i","kind":"switch","runtime":"codex","synthetic_status":"unknown"}),
    ];
    assert!(!f.poll(rows.clone()).await?);
    let sent = f.sent();
    assert_eq!(sent.len(), rows.len());
    assert!(sent.iter().all(|s| s["body"]["state"] == "failed"));
    assert!(!json!(sent).to_string().contains("fixture-no-echo"));
    assert_eq!(fs::read(&f.cfg.path)?, before);
    assert!(f.poll(vec![json!({"id":"../bad"})]).await.is_err());
    assert_eq!(f.sent().len(), rows.len());
    Ok(())
}

#[tokio::test]
async fn sign_out_shared_restore_and_switch_reset_only_the_replaced_login() -> Result<()> {
    let mut f = Fixture::new().await?;
    let hop = json!({"runtime":"codex"});
    let own = json!({});
    assert!(
        f.poll(vec![
            json!({"id":"out","kind":"sign_out","runtime":"codex"})
        ])
        .await?
    );
    let signed_out = Accounts::open(&f.read()?)?;
    assert!(signed_out.choose(&own, &hop).is_err());
    assert!(signed_out.choose(&json!({"bot":"a"}), &hop).is_ok());
    assert!(
        f.poll(vec![
            json!({"id":"shared","kind":"use_shared_key","runtime":"codex"})
        ])
        .await?
    );
    assert_eq!(
        Accounts::open(&f.read()?)?.choose(&own, &hop)?.source,
        "shared"
    );
    assert!(f.poll(vec![json!({"id":"in","runtime":"codex"})]).await?);
    let previous = Accounts::open(&f.read()?)?;
    let lease = previous.choose_at(&own, &hop, 100)?;
    assert_eq!(lease.source, "login");
    let hold = json!({"kind":"turn_failed","limit":true});
    lease.try_record_at(&hold, 100)?;
    previous
        .choose_at(&json!({"bot":"a"}), &hop, 100)?
        .try_record_at(&hold, 100)?;
    let switch = json!({"id":"switch","kind":"switch","runtime":"codex"});
    f.reply(StatusCode::OK, "finishing");
    f.reply(StatusCode::BAD_GATEWAY, "failed");
    assert!(f.poll(vec![switch.clone()]).await?);
    assert!(f.relay.busy());
    let updated = Accounts::open(&f.read()?)?;
    assert!(!lease.current());
    assert!(updated.choose_at(&own, &hop, 101).is_ok());
    assert!(updated.choose_at(&json!({"bot":"a"}), &hop, 101).is_err());
    assert!(!f.poll(vec![switch.clone()]).await?);
    assert!(!f.relay.busy());
    assert!(!f.poll(vec![switch]).await?);
    let log = f.sent();
    assert_eq!(log[3]["body"]["state"], "finishing");
    assert_eq!(log[4], log[5]);
    assert_eq!(log.len(), 6);
    assert_eq!(
        f.read()?.integrations["accounts"]["login_revisions"][""]["codex"],
        2
    );
    Ok(())
}

#[tokio::test]
async fn delayed_confirmation_cannot_remove_a_changed_profile() -> Result<()> {
    let mut f = Fixture::new().await?;
    let work = json!({"id":"remove","kind":"remove","runtime":"codex","profile":"work"});
    f.reply(StatusCode::SERVICE_UNAVAILABLE, "failed");
    assert!(!f.poll(vec![work.clone()]).await?);
    assert!(f.relay.busy());
    let mut changed = f.read()?;
    changed
        .profiles
        .get_mut("work")
        .unwrap()
        .runtimes
        .insert("claude".into(), false);
    changed.save()?;
    assert!(!f.poll(vec![work]).await?);
    assert_eq!(f.read()?.profiles, changed.profiles);
    assert_eq!(f.sent().last().unwrap()["body"]["state"], "failed");
    Ok(())
}

#[tokio::test]
async fn connect_retries_with_a_fixed_marker_and_leaves_the_computer_alone() -> Result<()> {
    let mut f = Fixture::new().await?;
    let before = fs::read(&f.cfg.path)?;
    let work =
        json!({"id":"plan","runtime":"antigravity","kind":"connect","code":"fixture-no-echo"});
    f.reply(StatusCode::BAD_GATEWAY, "failed");
    assert!(!f.poll(vec![work.clone()]).await?);
    assert!(f.relay.busy());
    f.reply(StatusCode::OK, "done");
    assert!(!f.poll(vec![work]).await?);
    let log = f.sent();
    assert_eq!(log[0], log[1]);
    assert_eq!(log[0]["op"], "subscription");
    assert_eq!(log[0]["key"], "connect:plan");
    assert_eq!(log[0]["body"], json!({"value":"synthetic"}));
    assert_eq!(log[2]["body"]["state"], "done");
    assert!(!json!(log).to_string().contains("fixture-no-echo"));
    assert_eq!(fs::read(&f.cfg.path)?, before);
    Ok(())
}

#[tokio::test]
async fn uncertain_logout_suppresses_shared_key_but_uncertain_removal_keeps_profile() -> Result<()>
{
    let mut f = Fixture::new().await?;
    assert!(f.poll(vec![
        json!({"id":"out","kind":"sign_out","runtime":"codex","synthetic_status":"unknown"}),
        json!({"id":"rm","kind":"remove","profile":"work","runtime":"codex","synthetic_status":"unknown"}),
    ]).await?);
    let after = f.read()?;
    let hop = json!({"runtime":"codex"});
    let accounts = Accounts::new(&after)?;
    assert!(accounts.choose(&json!({}), &hop).is_err());
    assert!(accounts.choose(&json!({"bot":"a"}), &hop).is_ok());
    assert_eq!(f.cfg.profiles, after.profiles);
    assert!(f.sent().iter().all(|s| s["body"]["state"] == "failed"));
    Ok(())
}
