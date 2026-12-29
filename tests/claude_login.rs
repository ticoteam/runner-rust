//! All requests terminate at a local fixture. No command or account data.
use anyhow::Result;
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, Uri},
    routing::post,
};
use chrono::Utc;
use runner_rust::{
    accounts::{Accounts, Lease, claude::Logins},
    hub::Hub,
    state::Config,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

#[derive(Default)]
struct Script {
    replies: VecDeque<(u16, Value)>,
    sent: Vec<(String, Value)>,
}

type Shared = Arc<Mutex<Script>>;

async fn answer(
    State(state): State<Shared>,
    uri: Uri,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut script = state.lock().unwrap();
    script.sent.push((uri.path().into(), body));
    let (status, reply) = script.replies.pop_front().unwrap_or((500, json!({})));
    (StatusCode::from_u16(status).unwrap(), Json(reply))
}

struct Fixture {
    root: tempfile::TempDir,
    config: Config,
    script: Shared,
    hub: Hub,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    async fn new(plans: Vec<Value>, replies: Vec<(u16, Value)>) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let script = Arc::new(Mutex::new(Script {
            replies: replies.into(),
            sent: vec![],
        }));
        let app = Router::new()
            .route("/api/v2/runner-claude-logins", post(answer))
            .route("/api/v2/runner-claude-logins/{sid}/{op}", post(answer))
            .with_state(script.clone());
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", socket.local_addr()?);
        let config = root.path().join("runner.json");
        let data = json!({"synthetic":true,"url":url,"integrations":{"claude_login":true,
            "accounts":{"subscriptions":plans}}});
        fs::write(&config, data.to_string())?;
        Ok(Self {
            root,
            config: Config::open(&config)?,
            script,
            hub: Hub::new(&url)?,
            task: tokio::spawn(async move { axum::serve(socket, app).await.unwrap() }),
        })
    }

    fn relay(&self, accounts: &Accounts) -> Result<Logins> {
        Logins::new(self.root.path(), accounts.clone())
    }

    fn sent(&self) -> Vec<(String, Value)> {
        self.script.lock().unwrap().sent.clone()
    }
}

fn plan(id: &str, runtime: &str) -> Value {
    json!({"id":id,"runtime":runtime,"active":true,"revision":1})
}

fn hold(accounts: &Accounts, id: &str, runtime: &str, revision: u64) -> Result<Lease> {
    accounts.choose(
        &json!({"subscriptions":[{"id":id,"runtime":runtime,"revision":revision}]}),
        &json!({"runtime":runtime}),
    )
}

fn rotation() -> Value {
    json!({"synthetic":true,"provider":"claude","subscription":"p","revision":1,
        "lease":"turn-1","fixture":"rotated"})
}

fn reading(id: &str, provider: &str, subscription: &str) -> Value {
    json!({"synthetic":true,"id":id,"subscription":subscription,"provider":provider,
        "fixture":"recorded","models":true})
}

#[tokio::test]
async fn journal_survives_restart_and_only_ack_advances_revision() -> Result<()> {
    let response = json!({"refreshes":[rotation()]});
    let fixture = Fixture::new(
        vec![plan("p", "claude")],
        vec![
            (200, response.clone()),
            (503, json!({})),
            (429, json!({})),
            (200, json!({"stored":true,"revision":2})),
            (200, response),
        ],
    )
    .await?;
    let hub = &fixture.hub;
    let journal = fixture.root.path().join("synthetic-claude-logins");
    {
        let accounts = Accounts::open(&fixture.config)?;
        let mut relay = fixture.relay(&accounts)?;
        assert!(relay.poll(hub, true, || {}).await.is_err());
        let pending = fs::read_dir(&journal)?.next().unwrap()?.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&pending)?.permissions().mode() & 0o777, 0o600);
        }
        let body: Value = serde_json::from_slice(&fs::read(pending)?)?;
        assert_eq!(body["state"], "succeeded");
        assert!(body.get("value").is_none());
    }
    let accounts = Accounts::open(&fixture.config)?;
    let old = hold(&accounts, "p", "claude", 1)?;
    let mut relay = fixture.relay(&accounts)?;
    assert!(relay.poll(hub, false, || {}).await.is_err());
    assert!(old.current());
    relay.poll(hub, false, || {}).await?;
    assert!(!old.current());
    assert!(hold(&accounts, "p", "claude", 1).is_err());
    assert!(hold(&accounts, "p", "claude", 2).is_ok());
    assert_eq!(fs::read_dir(journal)?.count(), 0);
    let sent = fixture.sent();
    assert_eq!(sent.len(), 5);
    assert_eq!(sent[0].1, json!({"live":[]}));
    assert!(sent[1].0.ends_with("/p/refreshed"));
    assert_eq!(sent[1], sent[2]);
    assert_eq!(sent[2], sent[3]);
    assert_eq!(
        sent[1].1,
        json!({"synthetic":true,"lease":"turn-1","revision":1,"state":"succeeded"})
    );
    assert_eq!(sent[4].1["live"][0]["revision"], 2);
    Ok(())
}

#[tokio::test]
async fn refused_rotation_requests_resync_without_downgrading_admission() -> Result<()> {
    for (code, reply) in [(200, json!({"stored":false})), (409, json!({}))] {
        let fixture = Fixture::new(
            vec![plan("p", "claude")],
            vec![
                (200, json!({"refreshes":[rotation()]})),
                (code, reply),
                (
                    200,
                    json!({"tokens":[{"subscription":"p","synthetic":true,"revision":3}]}),
                ),
            ],
        )
        .await?;
        let accounts = Accounts::new(&fixture.config)?;
        let old = hold(&accounts, "p", "claude", 1)?;
        let mut relay = fixture.relay(&accounts)?;
        relay.poll(&fixture.hub, true, || {}).await?;
        assert!(old.current());
        assert!(hold(&accounts, "p", "claude", 0).is_err());
        relay.poll(&fixture.hub, true, || {}).await?;
        assert_eq!(fixture.sent()[2].1["live"][0]["revision"], 0);
        assert!(!old.current());
        assert!(hold(&accounts, "p", "claude", 3).is_ok());
    }
    Ok(())
}

#[tokio::test]
async fn live_pages_apply_immediately_and_first_page_jobs_survive_later_errors() -> Result<()> {
    let mut plans: Vec<_> = (0..50).map(|n| plan(&format!("c{n}"), "claude")).collect();
    plans.push(plan("x", "codex"));
    let first = json!({"inbox_rewrites":true,
        "tokens":[{"synthetic":true,"subscription":"c0","revision":2}],
        "usage":[reading("u", "codex", "x")]});
    let fixture = Fixture::new(
        plans,
        vec![
            (200, first),
            (503, json!({})),
            (200, json!({})),
            (200, json!({})),
            (
                200,
                json!({"inbox_rewrites":true,"usage":[reading("ignored","codex","x")],
                    "tokens":[{"synthetic":true,"subscription":"x","revision":4}]}),
            ),
        ],
    )
    .await?;
    let accounts = Accounts::new(&fixture.config)?;
    let held: Vec<_> = (0..50)
        .map(|n| hold(&accounts, &format!("c{n}"), "claude", 1))
        .collect::<Result<_>>()?;
    let codex = hold(&accounts, "x", "codex", 1)?;
    let mut relay = fixture.relay(&accounts)?;
    let mut woke = false;
    assert!(
        relay
            .poll(&fixture.hub, true, || woke = true)
            .await
            .is_err()
    );
    assert!(woke && !held[0].current() && codex.current());
    relay.poll(&fixture.hub, true, || panic!()).await?;
    assert!(!codex.current());
    let sent = fixture.sent();
    assert_eq!(sent.len(), 5);
    assert_eq!(sent[0].1["live"].as_array().unwrap().len(), 50);
    assert_eq!(
        sent[1].1,
        json!({"live":[{"subscription":"x","revision":1}]})
    );
    assert_eq!(sent[2].1, json!({"id":"u","state":"failed"}));
    assert_eq!(sent[3].1["live"][0]["revision"], 2);
    Ok(())
}

#[tokio::test]
async fn usage_projects_local_windows_and_catalogs_with_request_gates() -> Result<()> {
    let mut scoped = reading("scoped", "claude", "p");
    scoped["scoped_model"] = json!(true);
    let mut limited = reading("limited", "claude", "p");
    limited["fixture"] = json!("limited");
    limited["retry_after"] = json!(24);
    let mut named = reading("named", "codex", "x");
    named["display_names"] = json!(true);
    let jobs = json!({"usage":[scoped,limited,reading("plain","codex","x"),named,
        reading("past-limit","claude","p")]});
    let fixture = Fixture::new(
        vec![plan("p", "claude"), plan("x", "codex")],
        vec![
            (200, jobs.clone()),
            (200, json!({})),
            (422, json!({})),
            (200, json!({})),
            (200, json!({})),
            (200, jobs),
        ],
    )
    .await?;
    let accounts = Accounts::new(&fixture.config)?;
    let claude = hold(&accounts, "p", "claude", 1)?;
    let codex = hold(&accounts, "x", "codex", 1)?;
    let reset = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    for lease in [&claude, &codex] {
        for window in [json!(300), json!(10080), Value::Null] {
            lease.try_record(&json!({"kind":"rate_limits","scope":"model",
                "window_minutes":window,"used_percent":34,"resets_at":reset}))?;
        }
    }
    claude.list_models(&json!({"models":[{"resolvedModel":"claude-synthetic"}]}))?;
    codex.list_models(&json!({"data":[{"model":"gpt-example","displayName":"Example"}]}))?;
    let mut relay = fixture.relay(&accounts)?;
    for _ in 0..2 {
        relay.poll(&fixture.hub, true, || {}).await?;
    }
    let sent = fixture.sent();
    assert_eq!(sent.len(), 6);
    assert!(sent[1].0.ends_with("/p/usage"));
    assert_eq!(sent[1].1["seven_day"]["used_percent"], 34.0);
    assert_eq!(sent[1].1["five_hour"]["resets_at"], reset);
    assert_eq!(sent[1].1["scoped_model"], "Synthetic");
    assert_eq!(sent[1].1["models"][0]["model"], "Synthetic");
    assert_eq!(sent[1].1["claude_models"][0]["slug"], "claude-synthetic");
    assert_eq!(
        sent[2].1,
        json!({"state":"limited","id":"limited","retry_after":24})
    );
    assert!(sent[3].0.ends_with("/x/usage"));
    let model = &sent[3].1["codex_models"][0];
    assert_eq!(model["slug"], "gpt-example");
    assert!(model.get("display_name").is_none());
    assert_eq!(sent[4].1["codex_models"][0]["display_name"], "Example");
    assert!(claude.current() && codex.current());
    Ok(())
}

#[tokio::test]
async fn old_hub_cools_down_and_untrusted_fields_never_enter_the_journal() -> Result<()> {
    let mut extra = rotation();
    extra["value"] = json!("forbidden");
    let mut unsafe_id = rotation();
    unsafe_id["lease"] = json!("../escape");
    let mut unknown = rotation();
    unknown["subscription"] = json!("other");
    let mut unmarked = rotation();
    unmarked["synthetic"] = json!(false);
    let mut usage = reading("u", "claude", "p");
    usage["token"] = json!("forbidden");
    let reply = json!({"refreshes":[extra,unsafe_id,unknown,unmarked,rotation()],
        "usage":[usage],"tokens":[
            {"subscription":"p","synthetic":true,"revision":3,"value":"forbidden"},
            {"subscription":"p","revision":4}]});
    let fixture = Fixture::new(
        vec![plan("p", "claude")],
        vec![(405, json!({})), (200, reply)],
    )
    .await?;
    let accounts = Accounts::new(&fixture.config)?;
    let old = hold(&accounts, "p", "claude", 1)?;
    let mut relay = fixture.relay(&accounts)?;
    relay.poll(&fixture.hub, true, || {}).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(599)).await;
    relay.poll(&fixture.hub, true, || {}).await?;
    assert_eq!(fixture.sent().len(), 1);
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    relay.poll(&fixture.hub, true, || {}).await?;
    assert_eq!(fixture.sent().len(), 2);
    assert!(old.current());
    let journal = fixture.root.path().join("synthetic-claude-logins");
    assert_eq!(fs::read_dir(journal)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn interrupted_rotation_and_failed_fixtures_preserve_order_on_recovery() -> Result<()> {
    let mut rejected = rotation();
    rejected["lease"] = json!("turn-2");
    rejected["fixture"] = json!("signed_out");
    let mut unchanged = rotation();
    unchanged["lease"] = json!("turn-3");
    unchanged["fixture"] = json!("unchanged");
    let fixture = Fixture::new(
        vec![plan("p", "claude")],
        vec![
            (200, json!({"refreshes":[rotation(),rejected,unchanged]})),
            (503, json!({})),
            (200, json!({"stored":true,"revision":7})),
            (200, json!({})),
            (200, json!({})),
            (200, json!({})),
        ],
    )
    .await?;
    let accounts = Accounts::new(&fixture.config)?;
    let old = hold(&accounts, "p", "claude", 1)?;
    let mut relay = fixture.relay(&accounts)?;
    assert!(relay.poll(&fixture.hub, true, || {}).await.is_err());
    drop(relay);
    // Restore the disk image from immediately before the simulated result.
    let journal = fixture.root.path().join("synthetic-claude-logins");
    for item in fs::read_dir(journal)? {
        let path = item?.path();
        let mut body: Value = serde_json::from_slice(&fs::read(&path)?)?;
        if body["lease"] == "turn-1" {
            body["state"] = json!("prepared");
            fs::write(path, body.to_string())?;
        }
    }
    let mut relay = fixture.relay(&accounts)?;
    relay.poll(&fixture.hub, false, || {}).await?;
    let sent = fixture.sent();
    assert_eq!(sent.len(), 6);
    for (index, state) in ["failed", "rejected", "failed"].into_iter().enumerate() {
        let row = &sent[index + 2].1;
        assert_eq!(row["lease"], format!("turn-{}", index + 1));
        assert_eq!(row["state"], state);
    }
    assert!(old.current());
    Ok(())
}

#[tokio::test]
async fn usage_failures_are_remembered_but_expire_after_thirty_minutes() -> Result<()> {
    let jobs = json!({"usage":[reading("u","claude","p")]});
    let fixture = Fixture::new(
        vec![plan("p", "claude")],
        vec![
            (200, jobs.clone()),
            (503, json!({})),
            (200, jobs.clone()),
            (200, jobs),
            (200, json!({})),
        ],
    )
    .await?;
    let accounts = Accounts::new(&fixture.config)?;
    let mut relay = fixture.relay(&accounts)?;
    assert!(relay.poll(&fixture.hub, true, || {}).await.is_err());
    relay.poll(&fixture.hub, true, || {}).await?;
    assert_eq!(fixture.sent().len(), 3);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(1801)).await;
    tokio::time::resume();
    relay.poll(&fixture.hub, true, || {}).await?;
    let sent = fixture.sent();
    assert_eq!(sent.len(), 5);
    assert_eq!(sent[1].1, json!({"id":"u","state":"failed"}));
    assert_eq!(sent[1], sent[4]);
    Ok(())
}
