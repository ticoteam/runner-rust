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
    assert_eq!(saved["bot_profiles"], original["bot_profiles"]);
    let accounts = &saved["integrations"]["accounts"];
    assert!(accounts.get("bot_profiles").is_none());
    assert_eq!(saved["profiles"]["work"]["dir"], "profiles/work");
    assert_eq!(saved["profiles"]["work"]["share_operator"], false);
    assert_eq!(saved["integrations"]["untouched"], json!([7]));
    assert_eq!(saved["screen"], true);
    assert_eq!(f.read()?.profiles, f.cfg.profiles);
    f.read()?.save()?;
    assert_eq!(state::read::<Value>(&f.cfg.path)?, saved);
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
async fn old_and_new_assignments_survive_restart_handshake_and_rollback() -> Result<()> {
    let f = Fixture::new().await?;
    let mut legacy: Value = state::read(&f.cfg.path)?;
    legacy["default_profile"] = json!("own");
    legacy["profiles"]["own"] = json!({"share_operator":false,"runtimes":{"codex":true}});
    let local = json!({"c":"home","d":"","a":"work"});
    legacy["integrations"]["accounts"]["bot_profiles"] = local;
    state::write(&f.cfg.path, &legacy)?;
    f.read()?.save()?;
    let saved: Value = state::read(&f.cfg.path)?;
    let merged = json!({"a":"work","b":"home","c":"home"});
    assert_eq!(saved["bot_profiles"], merged);
    assert_eq!(saved["profiles"]["own"]["dir"], "profiles/own");
    let codex = json!({"runtime":"codex"});
    let request = |current| json!({"bot":"a","profile":"home","computer_logins_v1":current});
    for _ in 0..2 {
        let accounts = Accounts::open(&f.read()?)?;
        for (attempt, expected) in [
            (json!({"bot":"a"}), "work"),
            (json!({"bot":"a","profile":"home"}), "home"),
            (request(true), "own"),
            (request(false), "home"),
            (json!({"bot":"a"}), "work"),
            (json!({"bot":"c"}), "home"),
            (json!({"bot":"d"}), "own"),
        ] {
            assert_eq!(accounts.choose(&attempt, &codex)?.profile, expected);
        }
        let missing = json!({"bot":"a","profile":"gone"});
        assert!(accounts.choose(&missing, &codex).is_err());
    }
    Ok(())
}

async fn profile_command(cfg: &Config, args: &[&str]) -> Result<Value> {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_tico-runner"));
    cmd.env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(cfg.root())
        .arg("--config")
        .arg(&cfg.path)
        .arg("profile")
        .args(args)
        .kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), cmd.output()).await??;
    assert!(output.status.success());
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[tokio::test]
async fn cli_readd_keeps_isolated_logins_without_leaking_into_shared_mode() -> Result<()> {
    let f = Fixture::new().await?;
    let added = profile_command(&f.cfg, &["add", "work"]).await?;
    assert_eq!(added["default_profile"], "work");
    profile_command(&f.cfg, &["add", "work"]).await?;
    assert_eq!(f.read()?.profiles, f.cfg.profiles);
    let hop = json!({"runtime":"codex"});
    let computer = json!({"computer_logins_v1":true});
    for (args, source) in [
        (&["add", "work", "--share-operator"][..], "shared"),
        (&["add", "work"][..], "profile"),
    ] {
        let added = profile_command(&f.cfg, args).await?;
        assert_eq!(added["default_profile"], "work");
        let accounts = Accounts::new(&f.read()?)?;
        assert_eq!(accounts.choose(&computer, &hop)?.source, source);
        let list = profile_command(&f.cfg, &["list"]).await?;
        let saved: Value = state::read(&f.cfg.path)?;
        assert_eq!(list["profiles"], saved["profiles"]);
        assert_eq!(saved["bot_profiles"]["a"], "work");
    }
    assert_eq!(fs::read_dir(f.cfg.root())?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn cli_relogin_invalidates_only_the_replaced_runtime_after_restart() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.cfg.add("work", false)?;
    let old = Accounts::open(&f.cfg)?;
    let own = json!({});
    let codex = json!({"runtime":"codex"});
    let claude = json!({"runtime":"claude"});
    let stale = old.choose_at(&own, &codex, 100)?;
    let hold = json!({"kind":"turn_failed","limit":true});
    stale.try_record_at(&hold, 100)?;
    old.choose_at(&own, &claude, 100)?
        .try_record_at(&hold, 100)?;
    profile_command(&f.cfg, &["add", "work"]).await?;
    let unchanged = Accounts::open(&f.read()?)?;
    assert!(unchanged.choose_at(&own, &codex, 101).is_err());
    profile_command(&f.cfg, &["login", "work", "codex"]).await?;
    let next = Accounts::open(&f.read()?)?;
    assert!(!stale.current());
    assert!(next.choose_at(&own, &codex, 101).is_ok());
    assert!(next.choose_at(&own, &claude, 101).is_err());
    assert_eq!(
        f.read()?.integrations["accounts"]["login_revisions"]["work"],
        json!({"codex":1})
    );
    Ok(())
}

#[tokio::test]
async fn stale_cli_edits_reload_and_failed_relogin_preserves_the_registration() -> Result<()> {
    let mut f = Fixture::new().await?;
    let mut stale = f.cfg.clone();
    f.cfg.add("work", false)?;
    stale.add("second", false)?;
    assert_eq!(stale.default_profile.as_deref(), Some("work"));
    let mut fresh = f.read()?;
    fresh.default_profile = Some("second".into());
    fresh.integrations["accounts"]["login_revisions"]["second"]["codex"] = json!(u64::MAX);
    fresh.save()?;
    let before = fs::read(&fresh.path)?;
    assert!(stale.login("work", "codex").is_err());
    assert!(fresh.login("second", "codex").is_err());
    assert!(fresh.profiles["second"].runtimes.is_empty());
    assert_eq!(fs::read(&fresh.path)?, before);
    assert_eq!(f.read()?.integrations["untouched"], json!([7]));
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
