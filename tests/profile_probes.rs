//! Account and usage reads that a sign-in overtakes, through the supervisor's
//! usage refresh. The loopback hub stands in for the provider. Nothing here
//! signs in, starts a provider or reads a real home.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use futures_util::stream;
use runner_rust::{accounts::Accounts, hub::Hub, state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    future::pending,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Notify, mpsc, watch},
    time::timeout,
};

fn week(used: i64) -> Value {
    let reset = chrono::Utc::now() + chrono::Duration::days(1);
    json!({"kind":"rate_limits","window_minutes":10080,"used_percent":used,
        "resets_at":reset.to_rfc3339()})
}

fn account(email: &str) -> Value {
    json!({"account":{"type":"chatgpt","email":email,"planType":"plus"}})
}

fn signed_out() -> Value {
    json!({"account":null,"requiresOpenaiAuth":true})
}

fn answer(status: Value, limits: Value) -> Value {
    json!({"synthetic":true,"status":status,"limits":limits})
}

fn register(root: &Path, url: &str) -> Result<Config> {
    let path = root.join("runner.json");
    let settings = json!({
        "synthetic":true, "capacity":1, "url":url, "default_profile":"lab",
        "profiles":{
            "lab":{"dir":"profiles/lab","runtimes":{"claude":true,"codex":true}},
            "shared":{"share_operator":true}
        },
        "integrations":{"profile_logins":true,"accounts":{}}
    });
    std::fs::write(&path, settings.to_string())?;
    Config::open(&path)
}

/// How far the sign-in under the first read has come.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Stage {
    Waiting,
    /// The first read is at the provider.
    Reading,
    /// The new sign-in is in the registration. The runner still holds the
    /// accounts it opened before.
    Saved,
    /// The runner has opened the accounts again.
    Reopened,
}

struct Seen {
    reads: Vec<Value>,
    reports: Vec<(String, Value)>,
    beats: Vec<Value>,
    events: Option<mpsc::UnboundedReceiver<&'static str>>,
}

struct Desk {
    seen: Mutex<Seen>,
    stage: watch::Sender<Stage>,
    /// The first read is answered once the sign-in gets this far.
    release: Stage,
    overtaken: Value,
    reported: Notify,
    hints: mpsc::UnboundedSender<&'static str>,
}

impl Desk {
    /// Ask for another refresh and a heartbeat even if nothing changed.
    fn wake(&self) {
        for kind in ["subscription_refresh", "capacity"] {
            // The runner may have dropped the hint stream while stopping.
            let _ = self.hints.send(kind);
        }
    }

    fn reported(&self, id: &str) -> bool {
        let seen = self.seen.lock().unwrap();
        seen.reports.iter().any(|(known, _)| known == id)
    }

    async fn read(&self, body: Value) -> Value {
        let first = {
            let mut seen = self.seen.lock().unwrap();
            seen.reads.push(body);
            seen.reads.len() == 1
        };
        if !first {
            return answer(account("new@example.test"), json!([week(12)]));
        }
        self.stage.send_replace(Stage::Reading);
        self.wake();
        let mut stage = self.stage.subscribe();
        stage.wait_for(|now| *now >= self.release).await.unwrap();
        self.overtaken.clone()
    }

    fn logins(&self) -> Value {
        let stage = *self.stage.borrow();
        match stage {
            Stage::Waiting | Stage::Reopened => json!({"logins":[]}),
            Stage::Reading => json!({"logins":[{"id":"next","runtime":"codex"}]}),
            Stage::Saved => {
                // This poll belongs to a later pass than the one that saved.
                self.stage.send_replace(Stage::Reopened);
                json!({"logins":[]})
            }
        }
    }

    async fn signed_in(&self) -> Value {
        if *self.stage.borrow() == Stage::Reading {
            self.stage.send_replace(Stage::Saved);
            if self.release == Stage::Saved {
                // Hold the runner between saving and reopening until it has
                // dealt with the overtaken answer.
                let _ = timeout(Duration::from_millis(1500), self.reported.notified()).await;
            }
        }
        self.wake();
        json!({})
    }

    fn work(&self) -> Value {
        let id = if !self.reported("old") {
            "old"
        } else if *self.stage.borrow() == Stage::Reopened && !self.reported("new") {
            "new"
        } else {
            return json!({"refreshes":[]});
        };
        json!({"refreshes":[
            {"id":id,"profile":"lab","runtime":"codex","synthetic_read":true}]})
    }

    fn report(&self, id: &str, body: Value) -> Value {
        let mut seen = self.seen.lock().unwrap();
        seen.reports.push((id.to_owned(), body));
        drop(seen);
        self.reported.notify_one();
        self.wake();
        json!({})
    }

    fn beat(&self, body: Value) -> Value {
        let done = self.reported("new") && lab(&body)["account"]["email"] == "new@example.test";
        self.seen.lock().unwrap().beats.push(body);
        json!({"subscription_accounts":true,"restart":done})
    }
}

/// The profile's Codex row in a heartbeat.
fn lab(beat: &Value) -> &Value {
    beat["profiles"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "lab"))
        .map_or(&Value::Null, |row| &row["runtimes"]["codex"])
}

async fn manage(State(desk): State<Arc<Desk>>, uri: Uri, body: String) -> Response {
    let body = || serde_json::from_str::<Value>(&body).unwrap();
    let path = uri.path().strip_prefix("/api/v2/").unwrap_or_default();
    let reply = match path {
        "runners/me/events" => {
            let Some(events) = desk.seen.lock().unwrap().events.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let hints = stream::unfold(events, |mut events| async move {
                let kind = events.recv().await?;
                let hint = Event::default()
                    .event("runner")
                    .data(json!({"kind":kind}).to_string());
                Some((Ok::<_, Infallible>(hint), events))
            });
            return Sse::new(hints).into_response();
        }
        "runners/heartbeat" => desk.beat(body()),
        "runners/desired" => json!({"features":{}}),
        "config" => json!({}),
        "runners/assignments" => json!([]),
        "jobs/claim" => json!({"attempt":null}),
        "runner-browser-commands" => json!({"commands":[]}),
        "runner-logins" => desk.logins(),
        "runner-logins/next/report" => {
            assert_eq!(body()["state"], "signed_in");
            desk.signed_in().await
        }
        "runner-subscription-refreshes" => desk.work(),
        "runner-subscription-refreshes/old/report" => desk.report("old", body()),
        "runner-subscription-refreshes/new/report" => desk.report("new", body()),
        "runner-synthetic-account-reads" => desk.read(body()).await,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(reply).into_response()
}

/// Run the supervisor while a queued sign-in replaces the login that the
/// first read is about. A second read then finds the new account.
async fn overtake(overtaken: Value, release: Stage) -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let config = register(root.path(), &format!("http://{}", listener.local_addr()?))?;
    let path = config.path.clone();
    let (hints, events) = mpsc::unbounded_channel();
    let desk = Arc::new(Desk {
        seen: Mutex::new(Seen {
            reads: Vec::new(),
            reports: Vec::new(),
            beats: Vec::new(),
            events: Some(events),
        }),
        stage: watch::Sender::new(Stage::Waiting),
        release,
        overtaken,
        reported: Notify::new(),
        hints,
    });
    let app = Router::new().fallback(manage).with_state(desk.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // The hint stream normally answers at once. Leave room for periodic passes.
    let run = timeout(
        Duration::from_secs(50),
        supervisor::run(config, false, pending()),
    )
    .await;
    server.abort();
    run.context("the new account was never reported")??;

    let seen = desk.seen.lock().unwrap();
    let request = json!({"synthetic":true,"profile":"lab","runtime":"codex"});
    assert_eq!(seen.reads, [request.clone(), request]);
    let [(old, stale), (new, fresh)] = seen.reports.as_slice() else {
        panic!("expected two reports: {:?}", seen.reports);
    };
    assert_eq!((old.as_str(), new.as_str()), ("old", "new"));
    assert_eq!(
        *stale,
        json!({"profile":"lab","runtime":"codex","state":"failed"})
    );
    assert_eq!(fresh["state"], "succeeded");
    assert_eq!(fresh["weekly"]["used_percent"], 12);
    for beat in &seen.beats {
        assert!(!beat.to_string().contains("old@"), "{beat}");
        let row = lab(beat);
        assert_eq!(row["signed_in"], true, "{beat}");
        let used = &row["weekly"]["used_percent"];
        assert!(used.is_null() || *used == 12, "{beat}");
    }
    let last = lab(seen.beats.last().context("no heartbeat")?);
    assert_eq!(last["account"]["email"], "new@example.test");
    assert_eq!(last["weekly"]["used_percent"], 12);

    let saved = Config::open(&path)?;
    let revisions = &saved.integrations["accounts"]["login_revisions"];
    assert_eq!(revisions["lab"]["codex"], 1);
    let kept = Accounts::open(&saved)?.readiness()["codex"]["profiles"]["lab"].clone();
    assert_eq!(kept["authenticated"], "ready");
    assert_eq!(kept["weekly"]["used_percent"], 12);
    Ok(())
}

#[tokio::test]
async fn a_managed_read_answered_before_the_accounts_reopen_is_not_kept() -> Result<()> {
    let old = answer(account("old@example.test"), json!([week(91)]));
    overtake(old, Stage::Saved).await
}

#[tokio::test]
async fn a_managed_read_answered_after_the_accounts_reopen_is_not_kept() -> Result<()> {
    let old = answer(account("old@example.test"), json!([week(91)]));
    overtake(old, Stage::Reopened).await
}

#[tokio::test]
async fn a_managed_signed_out_answer_leaves_the_newer_sign_in() -> Result<()> {
    for release in [Stage::Saved, Stage::Reopened] {
        overtake(answer(signed_out(), json!([])), release)
            .await
            .with_context(|| format!("released at {release:?}"))?;
    }
    Ok(())
}

#[test]
fn a_saved_sign_in_refuses_an_older_read_before_the_accounts_reopen() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut config = register(root.path(), "http://127.0.0.1:11001")?;
    let accounts = Accounts::open(&config)?;
    let now = chrono::Utc::now().timestamp();
    let first = accounts.start_reading("lab", "codex")?;
    assert!(first.finish(&account("old@example.test"), &[week(40)], now)?);
    let before = accounts.readiness_at(now);
    let overtaken = [
        (account("old@example.test"), vec![week(91)]),
        (signed_out(), Vec::new()),
    ];
    let mut reads = Vec::new();
    for case in overtaken {
        reads.push((accounts.start_reading("lab", "codex")?, case));
    }

    config.integrations["accounts"]["login_revisions"] = json!({"lab":{"codex":1}});
    config.save()?;
    for (read, (status, limits)) in reads {
        assert!(read.finish(&status, &limits, now).is_err());
    }
    // Neither refused answer touched the accounts that are still open.
    assert_eq!(accounts.readiness_at(now), before);

    let next = Accounts::open(&config)?;
    let row = next.readiness_at(now)["codex"]["profiles"]["lab"].clone();
    assert_eq!(row["authenticated"], "ready");
    assert!(row["weekly"].is_null() && row["account"].is_null());
    let read = next.start_reading("lab", "codex")?;
    assert!(read.finish(&account("new@example.test"), &[week(12)], now)?);
    Ok(())
}

#[derive(Default)]
struct Script {
    work: VecDeque<Value>,
    answers: VecDeque<Value>,
    reads: usize,
    reports: Vec<Value>,
}

async fn serve(State(script): State<Arc<Mutex<Script>>>, uri: Uri, body: String) -> Json<Value> {
    let mut script = script.lock().unwrap();
    let path = uri.path().strip_prefix("/api/v2/").unwrap_or_default();
    Json(match path {
        "runner-subscription-refreshes" => {
            let work: Vec<_> = script.work.pop_front().into_iter().collect();
            json!({"refreshes":work})
        }
        "runner-synthetic-account-reads" => {
            script.reads += 1;
            script.answers.pop_front().unwrap_or_default()
        }
        _ => {
            script.reports.push(serde_json::from_str(&body).unwrap());
            json!({})
        }
    })
}

#[tokio::test]
async fn a_refresh_reports_only_the_week_its_own_read_found() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let accounts = Accounts::open(&register(root.path(), &url)?)?;
    let hub = Hub::new(&url)?;
    let script = Arc::new(Mutex::new(Script::default()));
    let app = Router::new().fallback(serve).with_state(script.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ops = || account("ops@example.test");
    let mut unmarked = answer(ops(), json!([week(77)]));
    unmarked["synthetic"] = json!(false);

    // The answer, the reported state and the week kept afterwards.
    let cases = [
        (answer(ops(), json!([week(33)])), "succeeded", json!(33)),
        (answer(ops(), json!([])), "unavailable", json!(33)),
        (answer(ops(), json!([week(140)])), "failed", json!(33)),
        (unmarked, "failed", json!(33)),
        (answer(Value::Null, json!([week(77)])), "failed", json!(33)),
        (answer(signed_out(), json!([])), "failed", Value::Null),
        // A signed-out login can still be read, so it can come back.
        (answer(ops(), json!([week(100)])), "succeeded", json!(100)),
    ];
    let count = cases.len();
    for (n, (reply, state, kept)) in cases.into_iter().enumerate() {
        {
            let mut script = script.lock().unwrap();
            script.answers.push_back(reply);
            script.work.push_back(json!({"id":format!("read-{n}"),
                "profile":"lab","runtime":"codex","synthetic_read":true}));
        }
        accounts.poll_refreshes(&hub, true).await?;
        let report = script.lock().unwrap().reports.pop().context("no report")?;
        assert_eq!(report["state"], state, "case {n}");
        assert_eq!(report.get("weekly").is_some(), state == "succeeded");
        let row = accounts.readiness()["codex"]["profiles"]["lab"].clone();
        assert_eq!(row["weekly"]["used_percent"], kept, "case {n}");
        if kept == json!(100) {
            assert_eq!(report["weekly"]["status"], "rejected");
        }
    }

    // Only an isolated Codex profile is read.
    for target in [
        json!({"profile":"shared","runtime":"codex"}),
        json!({"profile":null,"runtime":"codex"}),
        json!({"profile":"missing","runtime":"codex"}),
        json!({"profile":"lab","runtime":"claude"}),
        json!({"profile":"lab","runtime":"codex","subscription":"plan"}),
    ] {
        let mut work = target.clone();
        work["id"] = json!("other");
        work["synthetic_read"] = json!(true);
        script.lock().unwrap().work.push_back(work);
        accounts.poll_refreshes(&hub, true).await?;
        let mut expected = target;
        expected["state"] = json!("unavailable");
        assert_eq!(script.lock().unwrap().reports.pop(), Some(expected));
    }
    assert_eq!(script.lock().unwrap().reads, count);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn first_identification_fences_an_overlapping_sign_out_or_different_login() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let accounts = Accounts::open(&register(
        root.path(),
        &format!("http://{}", listener.local_addr()?),
    )?)?;
    let start = || accounts.start_reading("lab", "codex");
    let now = chrono::Utc::now().timestamp();
    let known = account("first@example.test");
    for _ in 0..2 {
        let (logout, replacement, matching) = (start()?, start()?, start()?);
        assert!(start()?.finish(&known, &[week(23)], now)?);
        assert!(!logout.finish(&signed_out(), &[], now)?);
        assert!(!replacement.finish(&account("other@example.test"), &[week(99)], now)?);
        assert_eq!(
            accounts.readiness()["codex"]["profiles"]["lab"]["weekly"]["used_percent"],
            23
        );
        assert!(matching.finish(&known, &[week(42)], now)?);
        assert!(start()?.finish(&signed_out(), &[], now)?);
    }
    Ok(())
}
