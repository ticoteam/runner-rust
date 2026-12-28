//! Profile changes during a run, removal and the windows a sign-out leaves.
//! Everything is synthetic metadata in a private temporary directory.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path as Part, State},
    http::{StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{get, post},
};
use futures_util::stream;
use runner_rust::{
    accounts::Accounts,
    hub::Hub,
    profiles::{self, Logins},
    state::{self, Config},
    supervisor,
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    future::pending,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle, time::timeout};

const LOOPBACK: &str = "http://127.0.0.1:12345";

fn registration(url: &str) -> Value {
    json!({
        "synthetic":true, "url":url, "capacity":2, "default_profile":"own",
        "profiles":{
            "own":{"dir":"profiles/own","runtimes":{"codex":true,"claude":true}},
            "work":{"dir":"profiles/work","runtimes":{"codex":true,"claude":true}},
            "guest":{"dir":"elsewhere/guest","runtimes":{"codex":true}}
        },
        "bot_profiles":{"sales":"work","ops":"own","visitor":"guest"},
        "integrations":{"profile_logins":true,"untouched":[7],"accounts":{}}
    })
}

fn registered(root: &TempDir, settings: &Value) -> Result<Config> {
    let path = root.path().join("runner.json");
    state::write(&path, settings)?;
    Config::open(&path)
}

/// Put a marker where each profile's login files would be.
fn folders(root: &Path) -> Result<()> {
    for label in ["profiles/own", "profiles/work", "elsewhere/guest"] {
        let home = root.join(label).join("codex");
        fs::create_dir_all(&home)?;
        fs::write(home.join("marker"), "synthetic")?;
    }
    Ok(())
}

fn names(config: &Config) -> Vec<&str> {
    config.profiles.keys().map(String::as_str).collect()
}

struct Runner {
    path: PathBuf,
    saved: Option<Vec<u8>>,
    seen: Vec<Vec<String>>,
    wake: mpsc::UnboundedSender<()>,
    events: Option<mpsc::UnboundedReceiver<()>>,
}

impl Runner {
    /// Edit the registration each time a report catches up with the last edit.
    fn beat(&mut self, body: &Value) -> Result<Value> {
        let reported: Vec<String> = body["profiles"]
            .as_array()
            .context("missing profile report")?
            .iter()
            .filter_map(|row| row["name"].as_str().map(str::to_owned))
            .collect();
        if let Some(saved) = self.saved.take() {
            assert_eq!(self.seen.last(), Some(&reported));
            fs::write(&self.path, saved)?;
            let mut config = Config::open(&self.path)?;
            assert!(!profiles::remove(&mut config, "set-two")?);
        } else if self.seen.last() != Some(&reported) {
            self.seen.push(reported);
            let mut config = Config::open(&self.path)?;
            match self.seen.len() {
                1 => config.add("set-two", false)?,
                2 => {
                    self.saved = Some(fs::read(&self.path)?);
                    fs::write(&self.path, b"{")?;
                }
                _ => return Ok(json!({"restart":true})),
            }
        }
        // The runner may have dropped the hint stream while stopping.
        let _ = self.wake.send(());
        Ok(json!({}))
    }
}

async fn manage(State(state): State<Arc<Mutex<Runner>>>, uri: Uri, body: String) -> Response {
    let mut runner = state.lock().unwrap();
    let reply = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(events) = runner.events.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let hints = stream::unfold(events, |mut events| async move {
                events.recv().await?;
                let hint = Event::default()
                    .event("runner")
                    .data(r#"{"kind":"capacity"}"#);
                Some((Ok::<_, Infallible>(hint), events))
            });
            return Sse::new(hints).into_response();
        }
        "/api/v2/runners/heartbeat" => {
            let body = serde_json::from_str(&body).unwrap();
            runner.beat(&body).unwrap()
        }
        "/api/v2/runners/desired" => json!({"features":{}}),
        "/api/v2/config" => json!({}),
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runner-subscription-refreshes" => json!({"refreshes":[]}),
        "/api/v2/runner-browser-commands" => json!({"commands":[]}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(reply).into_response()
}

#[tokio::test]
async fn a_run_reports_profiles_added_and_removed_without_a_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let settings = json!({
        "synthetic":true, "url":format!("http://{}", listener.local_addr()?), "capacity":1,
        "default_profile":"set-one",
        "profiles":{"set-one":{"dir":"profiles/set-one","runtimes":{"codex":true}}}
    });
    let config = registered(&root, &settings)?;
    let (wake, events) = mpsc::unbounded_channel();
    let state = Arc::new(Mutex::new(Runner {
        path: config.path.clone(),
        saved: None,
        seen: Vec::new(),
        wake,
        events: Some(events),
    }));
    let app = Router::new().fallback(manage).with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let path = config.path.clone();
    let run = supervisor::run(config, false, pending());
    // The hint stream normally answers at once. Leave room for the periodic pass.
    let result = timeout(Duration::from_secs(50), run).await;
    server.abort();
    result.context("the last profile report never arrived")??;
    assert_eq!(
        state.lock().unwrap().seen,
        [vec!["set-one"], vec!["set-one", "set-two"], vec!["set-one"]]
    );
    let saved = Config::open(&path)?;
    assert_eq!(saved.default_profile.as_deref(), Some("set-one"));
    Ok(())
}

#[test]
fn reload_takes_profile_edits_and_keeps_the_last_good_read() -> Result<()> {
    let root = tempfile::tempdir()?;
    let started = registered(&root, &registration(LOOPBACK))?;
    let mut changed = Config::open(&started.path)?;
    changed.add("new", false)?;
    changed.screen = true;
    changed.save()?;
    assert!(!started.screen);
    let now = profiles::reload(&started);
    assert!(now.fresh);
    assert!(now.config.screen);
    assert_eq!(names(&now.config), ["guest", "new", "own", "work"]);
    assert_eq!(names(&started), ["guest", "own", "work"]);

    let written: Value = state::read(&started.path)?;
    for broken in ["{", "[]", r#"{"synthetic":true}"#] {
        fs::write(&started.path, broken)?;
        let kept = profiles::reload(&now.config);
        assert!(!kept.fresh);
        assert!(!kept.config.screen);
        assert_eq!(kept.config.profiles, now.config.profiles);
        assert_eq!(kept.config.default_profile.as_deref(), Some("own"));
        assert_eq!(kept.config.integrations, now.config.integrations);
    }

    // A file for another hub supplies its profile fields and nothing else.
    let mut edited = written.clone();
    edited["url"] = json!("http://127.0.0.1:54321");
    edited["capacity"] = json!(9);
    edited["integrations"]["untouched"] = json!([8]);
    edited["profiles"] = json!({"other":{"dir":"elsewhere/other"}});
    edited["bot_profiles"] = json!({"ops":"other"});
    edited.as_object_mut().unwrap().remove("default_profile");
    state::write(&started.path, &edited)?;
    let moved = profiles::reload(&now.config);
    assert!(!moved.fresh);
    assert!(!moved.config.screen);
    assert_eq!(names(&moved.config), ["other"]);
    assert_eq!(profiles::folder(&moved.config, "other"), "elsewhere/other");
    assert_eq!(moved.config.default_profile, None);
    assert_eq!(moved.config.url, started.url);
    assert_eq!(moved.config.capacity, 2);
    assert_eq!(moved.config.integrations["untouched"], json!([7]));
    assert_eq!(
        moved.config.integrations["accounts"]["bot_profiles"],
        json!({"ops":"other"})
    );

    for key in ["profiles", "default_profile", "bot_profiles"] {
        edited.as_object_mut().unwrap().remove(key);
    }
    state::write(&started.path, &edited)?;
    let empty = profiles::reload(&moved.config).config;
    assert!(empty.profiles.is_empty());
    let accounts = &empty.integrations["accounts"];
    assert!(accounts.get("bot_profiles").is_none());

    state::write(&started.path, &written)?;
    let back = profiles::reload(&empty);
    assert!(back.fresh);
    assert!(back.config.screen);
    assert_eq!(back.config.profiles, now.config.profiles);
    Ok(())
}

#[test]
fn a_default_edited_out_by_hand_falls_back_to_the_computer_login() -> Result<()> {
    let root = tempfile::tempdir()?;
    let started = registered(&root, &registration(LOOPBACK))?;
    let mut edited: Value = state::read(&started.path)?;
    edited["profiles"].as_object_mut().unwrap().remove("own");
    state::write(&started.path, &edited)?;
    let before = fs::read(&started.path)?;
    let now = profiles::reload(&started);
    assert!(!now.fresh);
    assert_eq!(names(&now.config), ["guest", "work"]);
    let computer = json!({"computer_logins_v1":true});
    let lease = Accounts::new(&now.config)?.choose(&computer, &json!({"runtime":"codex"}))?;
    assert_eq!(lease.profile, "");
    assert_eq!(fs::read(&started.path)?, before);
    Ok(())
}

#[test]
fn removal_deletes_only_the_runners_folder_and_never_the_default() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut config = registered(&root, &registration(LOOPBACK))?;
    folders(config.root())?;
    let base = config.root().to_owned();
    let before = fs::read(&config.path)?;
    assert!(profiles::remove(&mut config, "own").is_err());
    assert!(profiles::remove(&mut config, "missing").is_err());
    assert_eq!(fs::read(&config.path)?, before);
    assert!(base.join("profiles/own/codex/marker").is_file());

    assert!(profiles::remove(&mut config, "work")?);
    assert!(!base.join("profiles/work").exists());
    let saved: Value = state::read(&config.path)?;
    assert!(saved["profiles"].get("work").is_none());
    assert_eq!(saved["profiles"]["guest"]["dir"], "elsewhere/guest");
    assert_eq!(
        saved["bot_profiles"],
        json!({"ops":"own","visitor":"guest"})
    );

    // Unlisted, never deleted. A second removal has nothing to remove.
    assert!(!profiles::remove(&mut config, "guest")?);
    assert!(base.join("elsewhere/guest/codex/marker").is_file());
    assert!(profiles::remove(&mut config, "guest").is_err());
    let saved = Config::open(&config.path)?;
    assert_eq!(names(&saved), ["own"]);
    assert_eq!(saved.default_profile.as_deref(), Some("own"));
    assert_eq!(saved.integrations["untouched"], json!([7]));
    assert!(base.join("profiles/own/codex/marker").is_file());
    Ok(())
}

#[test]
fn shared_missing_and_relabelled_folders_are_only_unlisted() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut settings = registration(LOOPBACK);
    settings["profiles"]["work"]["share_operator"] = json!(true);
    settings["profiles"]["gone"] = json!({"dir":"profiles/gone"});
    let mut config = registered(&root, &settings)?;
    folders(config.root())?;
    let base = config.root().to_owned();
    assert!(!profiles::remove(&mut config, "work")?);
    assert!(base.join("profiles/work/codex/marker").is_file());
    assert!(!profiles::remove(&mut config, "gone")?);
    assert_eq!(names(&config), ["guest", "own"]);

    // Adding over a foreign folder moves the profile. Its logins do not follow.
    config.add("guest", false)?;
    assert_eq!(profiles::folder(&config, "guest"), "profiles/guest");
    assert!(config.profiles["guest"].runtimes.is_empty());
    fs::create_dir_all(base.join("profiles/guest"))?;
    assert!(profiles::remove(&mut config, "guest")?);
    assert!(!base.join("profiles/guest").exists());
    assert!(base.join("elsewhere/guest/codex/marker").is_file());

    for dir in [
        "/elsewhere/guest",
        "elsewhere/../guest",
        "elsewhere//guest",
        "Profiles/own",
        "",
    ] {
        let mut invalid = registration(LOOPBACK);
        invalid["profiles"]["guest"]["dir"] = json!(dir);
        state::write(&config.path, &invalid)?;
        assert!(Config::open(&config.path).is_err());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_a_folder_is_never_followed() -> Result<()> {
    use std::os::unix::fs::symlink;
    for linked_parent in [false, true] {
        let root = tempfile::tempdir()?;
        let mut config = registered(&root, &registration(LOOPBACK))?;
        let base = config.root().to_owned();
        let target = base.join("elsewhere");
        fs::create_dir_all(target.join("work"))?;
        fs::write(target.join("work/marker"), "synthetic")?;
        if linked_parent {
            symlink(&target, base.join("profiles"))?;
        } else {
            fs::create_dir(base.join("profiles"))?;
            symlink(target.join("work"), base.join("profiles/work"))?;
        }
        assert!(!profiles::remove(&mut config, "work")?);
        assert!(target.join("work/marker").is_file());
        assert!(!Config::open(&config.path)?.profiles.contains_key("work"));
    }
    Ok(())
}

#[derive(Default)]
struct Queue {
    rows: Vec<Value>,
    refuse: Option<&'static str>,
    sent: Vec<Value>,
}

type Shared = Arc<Mutex<Queue>>;

async fn report(
    State(state): State<Shared>,
    Part((id, _)): Part<(String, String)>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut queue = state.lock().unwrap();
    let answer = match queue.refuse.take() {
        Some(state) => json!({"state":state}),
        None => json!({"state":body["state"]}),
    };
    queue.sent.push(json!([id, body["state"], body["message"]]));
    Json(answer)
}

struct Relay {
    config: Config,
    hub: Hub,
    state: Shared,
    logins: Logins,
    server: JoinHandle<()>,
    _root: TempDir,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Relay {
    async fn new() -> Result<Self> {
        let state = Shared::default();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .route(
                "/api/v2/runner-logins",
                get(|State(state): State<Shared>| async move {
                    Json(json!({"logins":state.lock().unwrap().rows}))
                }),
            )
            .route("/api/v2/runner-logins/{id}/{op}", post(report))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir()?;
        let config = registered(&root, &registration(&url))?;
        folders(config.root())?;
        Ok(Self {
            config,
            hub: Hub::new(&url)?,
            state,
            logins: Logins::default(),
            server,
            _root: root,
        })
    }

    /// Offer one piece of work and return its final report.
    async fn work(&mut self, row: Value) -> Result<(bool, Value)> {
        self.state.lock().unwrap().rows = vec![row];
        let changed = self.logins.poll(&self.config, &self.hub).await?;
        let last = self.state.lock().unwrap().sent.last().cloned();
        Ok((changed, last.context("nothing was reported")?))
    }

    fn saved(&self) -> Result<Config> {
        Config::open(&self.config.path)
    }
}

fn remove(id: &str, profile: &str, runtime: &str) -> Value {
    json!({"id":id,"kind":"remove","profile":profile,"runtime":runtime})
}

#[tokio::test]
async fn queue_removal_keeps_a_folder_until_confirmed_and_its_last_login_leaves() -> Result<()> {
    let mut relay = Relay::new().await?;
    let base = relay.config.root().to_owned();
    let marker = base.join("profiles/work/codex/marker");

    relay.state.lock().unwrap().refuse = Some("cancelled");
    assert!(!relay.work(remove("r1", "work", "codex")).await?.0);
    assert!(marker.is_file());
    let (changed, last) = relay.work(remove("r2", "work", "codex")).await?;
    assert!(changed);
    assert_eq!(
        last,
        json!(["r2", "done", "Other logins still use this profile"])
    );
    assert!(marker.is_file());
    let (changed, last) = relay.work(remove("r3", "work", "claude")).await?;
    assert!(changed);
    assert_eq!(last, json!(["r3", "done", "Profile removed"]));
    assert!(!base.join("profiles/work").exists());

    let (changed, last) = relay.work(remove("r4", "guest", "codex")).await?;
    assert!(changed);
    assert_eq!(last[1], "done");
    assert!(base.join("elsewhere/guest/codex/marker").is_file());

    let (changed, last) = relay.work(remove("r5", "own", "codex")).await?;
    assert!(!changed);
    assert_eq!(last[1], "failed");
    assert!(base.join("profiles/own/codex/marker").is_file());
    let saved = relay.saved()?;
    assert_eq!(names(&saved), ["own"]);
    assert_eq!(saved.default_profile.as_deref(), Some("own"));
    Ok(())
}

fn weekly(accounts: &Accounts, runtime: &str, profile: &str) -> Value {
    accounts.readiness_at(101)[runtime]["profiles"][profile]["weekly"]["used_percent"].clone()
}

fn reading(percent: u32) -> Value {
    json!({"kind":"rate_limits","window_minutes":10080,"used_percent":percent})
}

#[tokio::test]
async fn sign_out_drops_the_windows_limit_and_account_of_that_login_only() -> Result<()> {
    let mut relay = Relay::new().await?;
    let own = json!({});
    let codex = json!({"runtime":"codex"});
    let accounts = Accounts::open(&relay.config)?;
    let old = accounts.choose_at(&own, &codex, 100)?;
    old.try_identity(&json!({"account":{"type":"chatgpt","email":"old@example.test"}}))?;
    old.try_record_at(&reading(100), 100)?;
    old.try_record_at(&json!({"kind":"turn_failed","limit":true}), 100)?;
    for (attempt, runtime, percent) in [
        (&own, "claude", 41),
        (&json!({"profile":"work"}), "codex", 23),
    ] {
        accounts
            .choose_at(attempt, &json!({"runtime":runtime}), 100)?
            .try_record_at(&reading(percent), 100)?;
    }
    assert_eq!(weekly(&accounts, "codex", "own"), 100);
    assert!(accounts.choose_at(&own, &codex, 101).is_err());

    let out = json!({"id":"out","kind":"sign_out","runtime":"codex"});
    let (changed, last) = relay.work(out).await?;
    assert!(changed);
    assert_eq!(last[1], "signed_out");
    let gone = Accounts::open(&relay.saved()?)?;
    assert!(!old.current());
    // A late reading from the old login must not reach the next one.
    let _ = old.try_record_at(&reading(99), 101);
    let row = gone.readiness_at(101)["codex"].clone();
    assert_eq!(row["authenticated"], "missing");
    for field in ["weekly", "limited_until", "account"] {
        assert!(row.get(field).is_none(), "{field}");
    }

    let (changed, last) = relay.work(json!({"id":"in","runtime":"codex"})).await?;
    assert!(changed);
    assert_eq!(last[1], "signed_in");
    let next = Accounts::open(&relay.saved()?)?;
    assert_eq!(weekly(&next, "codex", "own"), Value::Null);
    assert!(!next.readiness_at(101).to_string().contains("old@"));
    assert!(next.choose_at(&own, &codex, 101).is_ok());
    assert_eq!(weekly(&next, "claude", "own"), 41);
    assert_eq!(weekly(&next, "codex", "work"), 23);
    Ok(())
}

#[test]
fn a_profile_removed_and_listed_again_starts_without_its_old_windows() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut config = registered(&root, &registration(LOOPBACK))?;
    let work = json!({"profile":"work"});
    let codex = json!({"runtime":"codex"});
    let accounts = Accounts::open(&config)?;
    let lease = accounts.choose_at(&work, &codex, 100)?;
    lease.try_record_at(&reading(100), 100)?;
    lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), 100)?;
    assert_eq!(weekly(&accounts, "codex", "work"), 100);

    // Both edits land before anything reopens the account snapshot.
    let listed = config.profiles["work"].clone();
    profiles::remove(&mut config, "work")?;
    config.profiles.insert("work".into(), listed);
    config.save()?;
    let next = Accounts::open(&config)?;
    assert_eq!(weekly(&next, "codex", "work"), Value::Null);
    assert!(next.choose_at(&work, &codex, 101).is_ok());
    assert!(!lease.current());
    Ok(())
}
