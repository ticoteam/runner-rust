//! Usage windows of managed synthetic logins: which resets hold a login, which
//! reads are too old to keep, and what a hub is sent.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use futures_util::stream;
use runner_rust::{accounts::Accounts, state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 86400;
const SHORT_HOLD: i64 = 1800;

fn at(time: i64) -> String {
    chrono::DateTime::from_timestamp(time, 0)
        .unwrap()
        .to_rfc3339()
}

fn settings(url: &str) -> Value {
    json!({
        "synthetic":true, "capacity":1, "url":url,
        "profiles":{"lab":{"share_operator":false,"runtimes":{"claude":true,"codex":true}}},
        "integrations":{"accounts":{
            "sources":{"claude":{"login":true},"codex":{"login":true}},
            "subscriptions":[{"id":"plan","runtime":"claude","revision":1,"active":true}]
        }}
    })
}

fn fixture() -> Result<(TempDir, Config)> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    std::fs::write(&path, settings("http://127.0.0.1:11001").to_string())?;
    let config = Config::open(&path)?;
    Ok((root, config))
}

fn memory() -> Result<Accounts> {
    let config: Config = serde_json::from_value(settings("http://127.0.0.1:11001"))?;
    Accounts::new(&config)
}

fn on(runtime: &str) -> Value {
    json!({"runtime":runtime})
}

fn lab() -> Value {
    json!({"profile":"lab"})
}

fn week(used: u32, reset: i64) -> Value {
    json!({"kind":"rate_limits","window_minutes":10080,"used_percent":used,
        "resets_at":at(reset)})
}

fn signed_in(email: &str, plan: &str) -> Value {
    json!({"loggedIn":true,"email":email,"subscriptionType":plan})
}

/// Fail a turn on its limit after some readings. Return the length of the hold.
fn hold(readings: &[Value], reset: Option<i64>) -> Result<Option<i64>> {
    let accounts = memory()?;
    let lease = accounts.choose_at(&lab(), &on("claude"), NOW)?;
    for reading in readings {
        lease.try_record_at(reading, NOW)?;
    }
    lease.try_record_at(
        &json!({"kind":"turn_failed","limit":true,"resets_at":reset.map(at)}),
        NOW,
    )?;
    let row = &accounts.readiness_at(NOW)["claude"]["profiles"]["lab"];
    Ok(row["limited_until"].as_i64().map(|until| until - NOW))
}

#[test]
fn the_latest_spent_window_within_eight_days_sets_the_hold() -> Result<()> {
    let window = |minutes: i64, used: Value, status: &str, after: i64| {
        json!({"kind":"rate_limits","window_minutes":minutes,"used_percent":used,
            "status":status,"resets_at":at(NOW + after)})
    };
    let five = window(300, json!(100), "allowed", 5400);
    let refused = window(300, Value::Null, "rejected", 2400);
    let open = window(10080, json!(64), "allowed", 90000);
    let spent = window(10080, Value::Null, "rejected", 90000);
    for (readings, expected) in [
        (vec![five.clone(), open.clone()], 5400),
        (vec![refused.clone(), open.clone()], 2400),
        (vec![refused, spent], 90000),
        (vec![open], SHORT_HOLD),
        (vec![], SHORT_HOLD),
        (vec![week(100, NOW - 60)], SHORT_HOLD),
        (vec![week(100, NOW + 8 * DAY)], 8 * DAY),
        (vec![week(100, NOW + 8 * DAY + 1)], SHORT_HOLD),
        // An unbelievable week leaves the shorter spent window in charge.
        (vec![five, week(100, NOW + 9 * DAY)], 5400),
    ] {
        assert_eq!(hold(&readings, None)?, Some(expected), "{readings:?}");
    }
    Ok(())
}

#[test]
fn a_failures_own_reset_obeys_the_same_eight_day_limit() -> Result<()> {
    for (after, expected) in [
        (3600, 3600),
        (8 * DAY, 8 * DAY),
        (8 * DAY + 1, SHORT_HOLD),
        (-60, SHORT_HOLD),
    ] {
        assert_eq!(hold(&[], Some(NOW + after))?, Some(expected), "{after}");
    }
    // Both limits are spent. The login works again after the later one.
    let spent = week(100, NOW + 2 * DAY);
    assert_eq!(hold(&[spent], Some(NOW + 3600))?, Some(2 * DAY));
    Ok(())
}

#[test]
fn a_spent_login_returns_at_its_reset_or_after_a_turn_works() -> Result<()> {
    for completed in [false, true] {
        let accounts = memory()?;
        let lease = accounts.choose_at(&lab(), &on("codex"), NOW)?;
        lease.try_record_at(&week(100, NOW + 3600), NOW)?;
        lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), NOW)?;
        let ready = |time| accounts.choose_at(&lab(), &on("codex"), time).is_ok();
        assert!(!ready(NOW + SHORT_HOLD + 60));
        if completed {
            let done = json!({"kind":"turn_completed","status":"completed"});
            lease.try_record_at(&done, NOW + 1)?;
            assert!(ready(NOW + 2));
        } else {
            assert!(!ready(NOW + 3599));
            assert!(ready(NOW + 3600));
        }
    }
    Ok(())
}

#[test]
fn a_spent_model_week_is_kept_beside_the_plan_week_and_holds_nothing_longer() -> Result<()> {
    let model = json!({"kind":"rate_limits","scope":"model","window_minutes":null,
        "used_percent":100,"status":"rejected","resets_at":at(NOW + 5 * DAY)});
    let accounts = memory()?;
    let lease = accounts.choose_at(&lab(), &on("claude"), NOW)?;
    lease.try_record_at(&week(17, NOW + DAY), NOW)?;
    lease.try_record_at(&model, NOW)?;
    let row = &accounts.readiness_at(NOW)["claude"]["profiles"]["lab"];
    assert_eq!(row["weekly"]["used_percent"], 17);
    assert_eq!(row["model_weekly"]["used_percent"], 100);
    let held = hold(&[week(17, NOW + DAY), model], None)?;
    assert_eq!(held, Some(SHORT_HOLD));
    Ok(())
}

#[test]
fn a_signed_out_read_cannot_clear_a_newer_sign_in() -> Result<()> {
    let (_root, config) = fixture()?;
    let accounts = Accounts::open(&config)?;
    let other = Accounts::open(&config)?;
    let signed_out = json!({"loggedIn":false});
    let stale = accounts.start_reading("lab", "claude")?;
    let lease = accounts.choose_at(&lab(), &on("claude"), NOW)?;

    // Another process sees the sign-out, then the next account.
    let first = other.start_reading("lab", "claude")?;
    assert!(first.finish(&signed_out, &[], NOW)?);
    assert!(other.choose_at(&lab(), &on("claude"), NOW).is_err());
    assert!(!lease.current());
    let status = signed_in("new@example.test", "max");
    let second = other.start_reading("lab", "claude")?;
    assert!(second.finish(&status, &[week(12, NOW + DAY)], NOW)?);

    assert!(!stale.finish(&signed_out, &[], NOW)?);
    lease.try_record_at(&week(99, NOW + DAY), NOW)?;
    let shown = other.readiness_at(NOW)["claude"]["profiles"]["lab"].clone();
    assert_eq!(shown["authenticated"], "ready");
    assert_eq!(shown["account"]["email"], "new@example.test");
    assert_eq!(shown["weekly"]["used_percent"], 12);

    let current = accounts.start_reading("lab", "claude")?;
    assert!(current.finish(&signed_out, &[], NOW)?);
    let gone = other.readiness_at(NOW)["claude"]["profiles"]["lab"].clone();
    assert_eq!(gone["authenticated"], "missing");
    assert!(gone["account"].is_null() && gone["weekly"].is_null());
    // The sign-out outlives a restart until a later read finds an account.
    let reopened = Accounts::open(&config)?;
    assert!(reopened.choose_at(&lab(), &on("claude"), NOW).is_err());
    let again = reopened.start_reading("lab", "claude")?;
    assert!(again.finish(&status, &[], NOW)?);
    assert!(reopened.choose_at(&lab(), &on("claude"), NOW).is_ok());
    Ok(())
}

#[test]
fn a_usage_read_started_before_a_sign_in_change_keeps_nothing() -> Result<()> {
    let accounts = memory()?;
    let old = json!({"account":{"type":"chatgpt","email":"old@example.test"}});
    let new = json!({"account":{"type":"chatgpt","email":"new@example.test"}});
    let limits = [week(91, NOW + DAY)];
    let stale = accounts.start_reading("lab", "codex")?;
    let signed_out = json!({"account":null,"requiresOpenaiAuth":true});
    let read = accounts.start_reading("lab", "codex")?;
    assert!(read.finish(&signed_out, &[], NOW)?);
    assert!(!stale.finish(&old, &limits, NOW)?);
    let row = accounts.readiness_at(NOW)["codex"]["profiles"]["lab"].clone();
    assert_eq!(row["authenticated"], "missing");
    assert!(!accounts.readiness_at(NOW).to_string().contains("old@"));

    let fresh = accounts.start_reading("lab", "codex")?;
    assert!(fresh.finish(&new, &limits, NOW)?);
    let row = accounts.readiness_at(NOW)["codex"]["profiles"]["lab"].clone();
    assert_eq!(row["account"]["email"], "new@example.test");
    assert_eq!(row["weekly"]["used_percent"], 91);
    // The computer's own login of the same runtime was never touched.
    assert!(accounts.choose_at(&json!({}), &on("codex"), NOW).is_ok());

    // No answer is neither an account nor a sign-out.
    for unknown in [Value::Null, json!({"account":null}), json!({"account":{}})] {
        let read = accounts.start_reading("lab", "codex")?;
        assert!(!read.finish(&unknown, &[week(3, NOW + DAY)], NOW)?);
    }
    assert_eq!(accounts.readiness_at(NOW)["codex"]["profiles"]["lab"], row);
    Ok(())
}

#[test]
fn only_a_different_account_drops_the_last_ones_windows() -> Result<()> {
    let accounts = memory()?;
    let lease = accounts.choose_at(&lab(), &on("claude"), NOW)?;
    lease.try_record_at(&week(100, NOW + DAY), NOW)?;
    lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), NOW)?;
    let used = || {
        accounts.readiness_at(NOW)["claude"]["profiles"]["lab"]["weekly"]["used_percent"].clone()
    };
    let read = |status: Value| {
        // A login on hold takes no turn but can still be read.
        accounts
            .start_reading("lab", "claude")?
            .finish(&status, &[], NOW)
    };
    assert!(read(signed_in("ops@example.test", "max"))?);
    assert!(read(signed_in("ops@example.test", "pro"))?);
    assert_eq!(used(), 100);
    assert!(lease.current());
    assert!(accounts.choose_at(&lab(), &on("claude"), NOW).is_err());

    assert!(read(signed_in("next@example.test", "pro"))?);
    assert_eq!(used(), Value::Null);
    assert!(!lease.current());
    let next = accounts.choose_at(&lab(), &on("claude"), NOW)?;
    next.try_record_at(&week(12, NOW + DAY), NOW)?;
    let key = json!({"loggedIn":true,"email":"next@example.test","authMethod":"apiKey"});
    assert!(read(key)?);
    assert_eq!(used(), Value::Null);
    Ok(())
}

#[test]
fn signing_out_the_computers_own_login_drops_only_its_windows() -> Result<()> {
    let (_root, mut config) = fixture()?;
    let accounts = Accounts::open(&config)?;
    let own = accounts.choose_at(&json!({}), &on("claude"), NOW)?;
    own.try_record_at(
        &json!({"kind":"rate_limits","window_minutes":300,"used_percent":53,
            "status":"allowed","resets_at":at(NOW + 3600)}),
        NOW,
    )?;
    own.try_record_at(&week(100, NOW + DAY), NOW)?;
    own.try_record_at(&json!({"kind":"turn_failed","limit":true}), NOW)?;
    for (target, runtime) in [(json!({}), "codex"), (lab(), "claude")] {
        accounts
            .choose_at(&target, &on(runtime), NOW)?
            .try_record_at(&week(23, NOW + DAY), NOW)?;
    }
    // The windows survive a restart while the login stays signed in.
    let kept = Accounts::open(&config)?.readiness_at(NOW);
    assert_eq!(kept["claude"]["five_hour"]["used_percent"], 53);
    assert_eq!(kept["claude"]["five_hour"]["status"], "allowed");
    assert_eq!(kept["claude"]["weekly"]["used_percent"], 100);
    let reading = accounts.start_reading("", "claude")?;

    config.integrations["accounts"]["signed_out"] = json!(["claude"]);
    config.save()?;
    let out = Accounts::open(&config)?;
    let row = out.readiness_at(NOW)["claude"].clone();
    assert_eq!(row["authenticated"], "missing");
    for field in ["five_hour", "weekly", "limited_until"] {
        assert!(row.get(field).is_none(), "{field}");
    }
    assert_eq!(row["profiles"]["lab"]["weekly"]["used_percent"], 23);
    assert_eq!(out.readiness_at(NOW)["codex"]["weekly"]["used_percent"], 23);
    assert!(out.start_reading("", "claude").is_err());
    let status = signed_in("old@example.test", "max");
    let late = reading.finish(&status, &[week(9, NOW + DAY)], NOW);
    assert!(late.is_err());

    config.integrations["accounts"]["signed_out"] = json!([]);
    config.save()?;
    let again = Accounts::open(&config)?;
    assert!(again.readiness_at(NOW)["claude"]["weekly"].is_null());
    assert!(again.choose_at(&json!({}), &on("claude"), NOW).is_ok());
    Ok(())
}

fn on_plan() -> Value {
    json!({"id":"turn-1","profile":"lab",
        "subscriptions":[{"id":"plan","runtime":"claude","revision":1}]})
}

#[test]
fn a_windows_origin_comes_from_the_login_that_ran_and_not_the_event() -> Result<()> {
    let accounts = memory()?;
    let mut event = week(40, NOW + DAY);
    event["origin"] = json!("subscription");
    event["subscription_id"] = json!("other");
    event["attempt_id"] = json!("other");
    let shown = || accounts.readiness_at(NOW)["claude"]["profiles"]["lab"]["weekly"].clone();
    accounts
        .choose_at(&lab(), &on("claude"), NOW)?
        .try_record_at(&event, NOW)?;
    let window = shown();
    assert_eq!(window["origin"], "login");
    assert!(window["subscription_id"].is_null() && window["attempt_id"].is_null());

    event["origin"] = json!("login");
    accounts
        .choose_at(&on_plan(), &on("claude"), NOW)?
        .try_record_at(&event, NOW)?;
    let window = shown();
    assert_eq!(window["origin"], "subscription");
    assert_eq!(window["subscription_id"], "plan");
    assert_eq!(window["attempt_id"], "turn-1");

    // A plan's reading outlives a sign-out of the login it was shown on.
    let read = accounts.start_reading("lab", "claude")?;
    assert!(read.finish(&json!({"loggedIn":false}), &[], NOW)?);
    assert_eq!(shown(), window);
    let read = accounts.start_reading("lab", "claude")?;
    assert!(read.finish(&signed_in("ops@example.test", "max"), &[event], NOW)?);
    assert_eq!(shown()["origin"], "login");
    Ok(())
}

struct Hub {
    answers: VecDeque<Value>,
    beats: Vec<Value>,
    wake: mpsc::UnboundedSender<()>,
    events: Option<mpsc::UnboundedReceiver<()>>,
}

type Shared = Arc<Mutex<Hub>>;

async fn serve(State(shared): State<Shared>, uri: Uri, bytes: Bytes) -> Response {
    let mut hub = shared.lock().unwrap();
    let data = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(events) = hub.events.take() else {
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
            hub.beats.push(serde_json::from_slice(&bytes).unwrap());
            if let Some(answer) = hub.answers.pop_front() {
                hub.wake.send(()).unwrap();
                answer
            } else {
                json!({"restart":true})
            }
        }
        "/api/v2/runners/desired" => json!({"features":{}}),
        "/api/v2/config" => json!({}),
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runner-subscription-refreshes" => json!({"refreshes":[]}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

#[tokio::test]
async fn heartbeats_send_origins_and_model_weeks_only_while_the_hub_reads_them() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let path = root.path().join("runner.json");
    std::fs::write(&path, settings(&url).to_string())?;
    let config = Config::open(&path)?;
    let accounts = Accounts::open(&config)?;
    for (target, used) in [(json!({}), 17), (on_plan(), 40)] {
        let lease = accounts.choose(&target, &on("claude"))?;
        for (minutes, scope) in [(json!(10080), Value::Null), (Value::Null, json!("model"))] {
            lease.try_record(&json!({"kind":"rate_limits","used_percent":used,
                "window_minutes":minutes,"scope":scope}))?;
        }
    }

    // Support for accounts, sources, attempts and model weeks in each answer.
    let offers = [
        [true, true, false, true],
        [true, false, true, false],
        [true, true, true, true],
        [true, false, false, false],
    ];
    let answers = offers
        .iter()
        .map(|[accounts, sources, attempts, models]| {
            json!({"subscription_accounts":accounts,"subscription_usage_sources":sources,
                "subscription_usage_attempts":attempts,"subscription_usage_models":models})
        })
        .collect();
    let (wake, events) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Hub {
        answers,
        beats: Vec::new(),
        wake,
        events: Some(events),
    }));
    let app = Router::new().fallback(serve).with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let run = supervisor::run(config, false, pending());
    let result = timeout(Duration::from_secs(20), run).await;
    server.abort();
    result.context("the runner never reached the last reply")??;

    let beats = std::mem::take(&mut shared.lock().unwrap().beats);
    assert_eq!(beats.len(), offers.len() + 1);
    // Nothing is known about the hub before its first answer.
    let first = &beats[0]["readiness"]["runtimes"]["claude"];
    assert!(first["weekly"].is_null() && first["model_weekly"].is_null());
    for (beat, [_, sources, attempts, models]) in beats[1..].iter().zip(offers) {
        let own = &beat["readiness"]["runtimes"]["claude"];
        assert_eq!(beat["profiles"][0]["name"], "lab");
        let named = &beat["profiles"][0]["runtimes"]["claude"];
        for (row, used, plan) in [(own, 17, false), (named, 40, true)] {
            assert_eq!(row["weekly"]["used_percent"], used);
            assert_eq!(row.get("model_weekly").is_some(), models);
            for field in ["weekly", "model_weekly"] {
                let Some(window) = row.get(field) else {
                    continue;
                };
                assert_eq!(window["used_percent"], used);
                assert_eq!(window.get("origin").is_some(), sources);
                assert_eq!(window.get("subscription_id").is_some(), sources);
                assert_eq!(
                    window.get("attempt_id").is_some(),
                    plan && sources && attempts
                );
                if sources {
                    let origin = if plan { "subscription" } else { "login" };
                    assert_eq!(window["origin"], origin);
                }
            }
        }
    }
    Ok(())
}
