//! Drive the managed supervisor against hubs that refuse newer report fields.
//! Account windows are seeded in the temporary registry. No turn runs here.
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
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::yield_now,
    time::{Instant, advance, timeout},
};

const MODEL_WEEKS: &str = "body.readiness.StructuredReadiness.runtimes.claude.model_weekly: Extra inputs are not permitted; body.profiles.0.runtimes.claude.model_weekly: Extra inputs are not permitted";
const BROWSER: &str = "body.readiness.StructuredReadiness.browser: Extra inputs are not permitted; body.readiness.dict[constrained-str,bool].schema_version: Input should be a valid boolean";
// Names neither an account nor a window. Only the last fallback applies.
const UNLOCATED: &str =
    "body.readiness.dict[constrained-str,bool].runtimes: Input should be a valid boolean";

enum Reply {
    /// Accept, then hint so a fresh heartbeat follows at once.
    Again(Value),
    Accept,
    Refuse(String),
    Finish,
}

type Answer = Box<dyn FnMut(&Value) -> Reply + Send>;

struct Hub {
    answer: Answer,
    beats: Vec<(Instant, Value)>,
    accepted: usize,
    wake: mpsc::UnboundedSender<()>,
    events: Option<mpsc::UnboundedReceiver<()>>,
}

type Shared = Arc<Mutex<Hub>>;

fn hub(live: bool, answer: impl FnMut(&Value) -> Reply + Send + 'static) -> Shared {
    let (wake, events) = mpsc::unbounded_channel();
    Arc::new(Mutex::new(Hub {
        answer: Box::new(answer),
        beats: Vec::new(),
        accepted: 0,
        wake,
        events: live.then_some(events),
    }))
}

fn beat(hub: &mut Hub, bytes: &Bytes) -> Response {
    let body: Value = serde_json::from_slice(bytes).unwrap();
    let reply = (hub.answer)(&body);
    hub.beats.push((Instant::now(), body));
    let answer = match reply {
        Reply::Refuse(detail) => {
            let error = json!({"code":"validation","retryable":false,"detail":detail});
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"error":error})),
            )
                .into_response();
        }
        Reply::Again(answer) => {
            hub.wake.send(()).unwrap();
            answer
        }
        Reply::Accept => json!({}),
        Reply::Finish => json!({"restart":true}),
    };
    hub.accepted += 1;
    Json(answer).into_response()
}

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
        "/api/v2/runners/heartbeat" => return beat(&mut hub, &bytes),
        "/api/v2/runners/desired" => json!({"features":{"readiness_browser":true}}),
        "/api/v2/config" => json!({}),
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runner-subscription-refreshes" => json!({"refreshes":[]}),
        "/api/v2/runner-browser-commands" => json!({"commands":[]}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

/// Give both Claude logins a reading in every window, as earlier turns would.
fn seed(config: &Config) -> Result<()> {
    let accounts = Accounts::open(config)?;
    for (target, five_hour, week, model) in [
        (json!({}), 53, 17, 71),
        (json!({"profile":"lab"}), 9, 3, 80),
    ] {
        let lease = accounts.choose(&target, &json!({"runtime":"claude"}))?;
        for (used, minutes, scope) in [
            (five_hour, json!(300), Value::Null),
            (week, json!(10080), Value::Null),
            (model, Value::Null, json!("model")),
        ] {
            lease.try_record(&json!({"kind":"rate_limits","used_percent":used,
                "window_minutes":minutes,"scope":scope}))?;
        }
    }
    Ok(())
}

struct Fixture {
    config: Config,
    server: tokio::task::JoinHandle<()>,
    _root: tempfile::TempDir,
}

async fn fixture(shared: &Shared) -> Result<Fixture> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let settings = json!({
        "synthetic":true, "capacity":80,
        "url":format!("http://{}", listener.local_addr()?),
        "profiles":{"lab":{"share_operator":false,"runtimes":{"claude":true}}},
        "integrations":{"browser_fixture":true,
            "accounts":{"sources":{"claude":{"computer":true}}}}
    });
    let path = root.path().join("runner.json");
    std::fs::write(&path, settings.to_string())?;
    let config = Config::open(&path)?;
    seed(&config)?;
    let app = Router::new().fallback(serve).with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok(Fixture {
        config,
        server,
        _root: root,
    })
}

/// Run until the hub answers `Finish` and return every posted body in order.
async fn exchange(answer: impl FnMut(&Value) -> Reply + Send + 'static) -> Result<Vec<Value>> {
    let shared = hub(true, answer);
    let lab = fixture(&shared).await?;
    let run = supervisor::run(lab.config, false, pending());
    let result = timeout(Duration::from_secs(20), run).await;
    lab.server.abort();
    result.context("the runner never reached the last reply")??;
    let beats = std::mem::take(&mut shared.lock().unwrap().beats);
    Ok(beats.into_iter().map(|(_, body)| body).collect())
}

/// Give fixed replies, then finish on the next heartbeat.
async fn scripted(replies: Vec<Reply>) -> Result<Vec<Value>> {
    let expected = replies.len() + 1;
    let mut replies = VecDeque::from(replies);
    let beats = exchange(move |_| replies.pop_front().unwrap_or(Reply::Finish)).await?;
    assert_eq!(beats.len(), expected);
    Ok(beats)
}

fn full() -> Value {
    json!({"subscription_accounts":true,"subscription_usage_models":true})
}

fn own(beat: &Value) -> &Value {
    &beat["readiness"]["runtimes"]["claude"]
}

fn lab(beat: &Value) -> &Value {
    let row = &beat["profiles"][0];
    assert_eq!(row["name"], "lab");
    &row["runtimes"]["claude"]
}

fn used(row: &Value) -> [Option<u64>; 3] {
    ["five_hour", "weekly", "model_weekly"].map(|field| row[field]["used_percent"].as_u64())
}

fn drop_fields(row: &mut Value, fields: &[&str]) {
    let row = row.as_object_mut().unwrap();
    for field in fields {
        assert!(row.remove(*field).is_some(), "{field} was not sent");
    }
}

/// The previous body without some fields of either Claude login.
fn without(beat: &Value, own: &[&str], lab: &[&str]) -> Value {
    let mut beat = beat.clone();
    drop_fields(&mut beat["readiness"]["runtimes"]["claude"], own);
    drop_fields(&mut beat["profiles"][0]["runtimes"]["claude"], lab);
    beat
}

fn position(beat: &Value, name: &str) -> Option<usize> {
    beat["capabilities"]
        .as_array()?
        .iter()
        .position(|offer| offer == name)
}

fn without_offer(beat: &Value, name: &str) -> Value {
    let index = position(beat, name).unwrap();
    let mut beat = beat.clone();
    beat["capabilities"].as_array_mut().unwrap().remove(index);
    beat
}

fn without_browser(beat: &Value) -> Value {
    let mut beat = beat.clone();
    drop_fields(&mut beat["readiness"], &["browser"]);
    beat
}

/// A floor hub reports its unknown capability first, then the browser report.
fn floor(beat: &Value) -> Option<String> {
    if let Some(index) = position(beat, "plan_usage_v1") {
        return Some(format!(
            "body.capabilities.{index}: Input should be 'assignment_instances_v1', 'task_lanes_v2' or 'make_page'"
        ));
    }
    beat["readiness"].get("browser").map(|_| BROWSER.to_owned())
}

#[tokio::test]
async fn a_rolled_back_hub_loses_only_model_weeks_until_it_reads_them_again() -> Result<()> {
    let accounts = json!({"subscription_accounts":true});
    let beats = scripted(vec![
        Reply::Again(full()),
        Reply::Refuse(MODEL_WEEKS.into()),
        Reply::Again(accounts),
        Reply::Again(full()),
    ])
    .await?;
    assert_eq!(used(own(&beats[1])), [Some(53), Some(17), Some(71)]);
    assert_eq!(used(lab(&beats[1])), [Some(9), Some(3), Some(80)]);
    let model = &["model_weekly"];
    assert_eq!(beats[2], without(&beats[1], model, model));
    // Both plan weeks still go. No timed hold delays the model weeks once
    // an answer advertises them again.
    assert_eq!(used(own(&beats[3])), [Some(53), Some(17), None]);
    assert_eq!(used(lab(&beats[3])), [Some(9), Some(3), None]);
    assert_eq!(used(own(&beats[4])), [Some(53), Some(17), Some(71)]);
    assert_eq!(used(lab(&beats[4])), [Some(9), Some(3), Some(80)]);
    Ok(())
}

#[tokio::test]
async fn account_windows_wait_for_support_and_leave_after_a_rollback() -> Result<()> {
    let beats = scripted(vec![
        Reply::Again(full()),
        Reply::Refuse(UNLOCATED.into()),
        Reply::Again(json!({})),
        Reply::Again(full()),
    ])
    .await?;
    // The first heartbeat and the first after a rollback carry the same rows.
    for beat in [&beats[0], &beats[3]] {
        assert_eq!(used(own(beat)), [None; 3]);
        assert_eq!(used(lab(beat)), [None, Some(3), None]);
        assert_eq!(own(beat)["installed"], true);
        assert_eq!(lab(beat)["signed_in"], true);
    }
    assert_eq!(
        beats[2],
        without(&beats[1], &["five_hour", "weekly"], &["five_hour"])
    );
    for beat in [&beats[1], &beats[4]] {
        assert_eq!(used(own(beat)), [Some(53), Some(17), Some(71)]);
        assert_eq!(used(lab(beat)), [Some(9), Some(3), Some(80)]);
    }
    Ok(())
}

#[tokio::test]
async fn a_floor_hub_loses_only_plan_usage_and_the_browser_report() -> Result<()> {
    let mut accepted = false;
    let beats = exchange(move |beat| {
        if let Some(detail) = floor(beat) {
            Reply::Refuse(detail)
        } else if std::mem::replace(&mut accepted, true) {
            Reply::Finish
        } else {
            Reply::Again(json!({}))
        }
    })
    .await?;
    assert_eq!(beats.len(), 4);
    assert_eq!(beats[0]["readiness"]["browser"]["chrome"], true);
    assert_eq!(beats[1], without_offer(&beats[0], "plan_usage_v1"));
    assert_eq!(beats[2], without_browser(&beats[1]));
    // The browser offer is separate from the refused report. The next
    // heartbeat omits both refused items from its first post.
    assert!(position(&beats[3], "browser_v1").is_some());
    assert_eq!(beats[3]["capabilities"], beats[2]["capabilities"]);
    assert!(beats[3]["readiness"].get("browser").is_none());
    Ok(())
}

#[tokio::test]
async fn own_login_refusals_hold_usage_and_key_apart() -> Result<()> {
    let refuse = |field: &str| {
        Reply::Refuse(format!(
            "body.readiness.StructuredReadiness.runtimes.claude.{field}: Extra inputs are not permitted"
        ))
    };
    let beats = scripted(vec![
        Reply::Again(full()),
        refuse("five_hour"),
        refuse("key"),
        Reply::Again(full()),
    ])
    .await?;
    assert_eq!(own(&beats[1])["key"]["source"], "computer");
    assert_eq!(beats[2], without(&beats[1], &["five_hour", "weekly"], &[]));
    assert_eq!(beats[3], without(&beats[2], &["key"], &[]));
    // Advertised support does not cut either hold short.
    assert_eq!(used(own(&beats[4])), [None, None, Some(71)]);
    assert!(own(&beats[4]).get("key").is_none());
    assert_eq!(used(lab(&beats[4])), [Some(9), Some(3), Some(80)]);
    Ok(())
}

#[tokio::test]
async fn mixed_refusals_give_up_one_kind_per_post() -> Result<()> {
    let capacity = "body.capacity: Input should be less than or equal to 32";
    let offer = "body.capabilities.0: Input should be 'make_page'";
    // The text order differs from the order in which fields are given up.
    let refuse = |items: &[&str]| Reply::Refuse(items.join("; "));
    let beats = scripted(vec![
        Reply::Again(full()),
        refuse(&[BROWSER, MODEL_WEEKS, capacity, offer]),
        refuse(&[BROWSER, MODEL_WEEKS, capacity]),
        refuse(&[BROWSER, MODEL_WEEKS]),
        refuse(&[BROWSER]),
        Reply::Again(full()),
    ])
    .await?;
    let first = beats[1]["capabilities"][0].as_str().unwrap();
    assert_eq!(beats[2], without_offer(&beats[1], first));
    assert_eq!(beats[2]["capacity"], 80);
    let mut clamped = beats[2].clone();
    clamped["capacity"] = json!(32);
    assert_eq!(beats[3], clamped);
    let model = &["model_weekly"];
    assert_eq!(beats[4], without(&beats[3], model, model));
    assert_eq!(beats[5], without_browser(&beats[4]));
    // Capacity is clamped per heartbeat and model weeks follow the answer.
    // The capability and browser report stay on their timed holds.
    assert_eq!(beats[6]["capacity"], 80);
    assert_eq!(used(own(&beats[6])), [Some(53), Some(17), Some(71)]);
    assert_eq!(beats[6]["capabilities"], beats[5]["capabilities"]);
    assert!(beats[6]["readiness"].get("browser").is_none());
    Ok(())
}

// Stay runnable during loopback I/O so the paused clock moves only when told.
async fn accepted(shared: &Shared, count: usize) {
    let start = std::time::Instant::now();
    while shared.lock().unwrap().accepted < count {
        assert!(start.elapsed() < Duration::from_secs(10), "hub stalled");
        yield_now().await;
    }
    for _ in 0..100 {
        yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn floor_refusals_are_retried_only_after_ten_minutes() -> Result<()> {
    let shared = hub(false, |beat| {
        floor(beat).map_or(Reply::Accept, Reply::Refuse)
    });
    let lab = fixture(&shared).await?;
    let (stop, stopped) = oneshot::channel::<()>();
    let run = supervisor::run(lab.config, false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    let exercise = async {
        accepted(&shared, 1).await;
        // Without a live stream every maintenance pass posts. The last step
        // is the first past ten minutes.
        for _ in 0..38 {
            let count = shared.lock().unwrap().accepted;
            advance(Duration::from_secs(16)).await;
            accepted(&shared, count + 1).await;
        }
    };
    let result = tokio::select! {
        done = &mut run => panic!("unexpected exit {done:?}"),
        () = exercise => {
            stop.send(()).unwrap();
            run.await
        }
    };
    lab.server.abort();
    result?;
    let hub = shared.lock().unwrap();
    let start = hub.beats[0].0;
    let mut refused = Vec::new();
    for (at, body) in &hub.beats {
        if floor(body).is_some() {
            let offered = position(body, "plan_usage_v1").is_some();
            refused.push((at.duration_since(start).as_secs(), offered));
        }
    }
    assert!(hub.beats.len() > 38);
    let [first, second, third, fourth] = refused[..] else {
        panic!("expected two refusals per probe: {refused:?}");
    };
    assert_eq!([first, second], [(0, true), (0, false)]);
    assert!(third.0 >= 600 && fourth.0 >= 600);
    assert_eq!([third.1, fourth.1], [true, false]);
    Ok(())
}
