//! Exercise the posted JSON, independently of the supervisor's offer table.
use anyhow::Result;
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use futures_util::stream;
use runner_rust::{state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

// One-based positions in the c4cf6bd113 contract, including withheld exits.
const PIN: [&str; 41] = [
    "task_lanes_v2",
    "session_roots_v1",
    "task_goals_v1",
    "capacity_continue_v1",
    "source_continue_v1",
    "model_sign_out_v1",
    "model_remove_v1",
    "model_connect_v1",
    "claude_login_v1",
    "turns_at_once_v1",
    "private_lanes_v1",
    "model_subscriptions_v1",
    "inbox_rewrites_v1",
    "inbox_rewrites_v2",
    "attempt_credentials_v1",
    "model_subscription_activation_v1",
    "browser_exit_v1",
    "threads_v1",
    "harness_allocation_v1",
    "make_page",
    "fork_session_v1",
    "fresh_session_v1",
    "plan_switch_resume_v1",
    "voice_sessions_v1",
    "push_hints_v1",
    "voice_session_resume_v1",
    "voice_inputs_v1",
    "relay_hints_v1",
    "model_exit_v1",
    "antigravity_plan_v1",
    "model_exit_claude_v1",
    "model_exit_codex_v1",
    "burst_preparation_v1",
    "antigravity_acp_v1",
    "compute_jobs_v1",
    "screen_v1",
    "browser_v1",
    "plan_usage_v1",
    "computer_logins_v1",
    "compute_jobs_v2",
    "burst_lease_v1",
];

// Positions removed on successive whole-list refusals, skipping absent names.
const ROLLBACK: [usize; 41] = [
    41, 40, 35, 14, 13, 34, 33, 32, 31, 30, 29, 15, 28, 27, 26, 25, 24, 23, 9, 38, 22, 21, 37, 20,
    19, 18, 16, 17, 12, 11, 10, 4, 5, 8, 7, 6, 39, 36, 3, 2, 1,
];

fn initial(without: &[usize]) -> Vec<&'static str> {
    (1..=PIN.len())
        .filter(|p| *p != 41)
        .filter(|p| cfg!(target_os = "linux") || ![35, 36, 40].contains(p))
        .filter(|p| !without.contains(p))
        .map(|p| PIN[p - 1])
        .collect()
}

fn fixture() -> Value {
    json!({
        "local":{"synthetic":true,"capacity":1,"screen":true,"integrations":{
            "profile_logins":true,"claude_login":true,"antigravity_plan":true,
            "inbox_rewrites":true,"attempt_grants":true,"accounts":{"disabled":[]},
            "browser_exit_fixture":true,"screen_fixture":true,"browser_fixture":true,"model_exit_fixture":true,
            "compute_jobs_v2":{"work_bytes":2147483648_u64,"docker_access":false}
        }},
        "features":{"screen_v1":true,"readiness_browser":true,
            "readiness_compute_jobs":true,"burst_preparation":true},
        "config":{"computer_logins_v1":true},
        "primary":[{"bot":"local","config":{"runtime":"pi"},"computer_logins_v1":true}],
        "guests":[{"bot":"guest","config":{"runtime":"pi"},"computer_logins_v1":true}]
    })
}

struct Hub {
    settings: Value,
    beats: Vec<Value>,
    rollback: bool,
    wake: mpsc::UnboundedSender<()>,
    events: Option<mpsc::UnboundedReceiver<()>>,
}

// Accept a reduced list before the 20-post limit, then issue another
// heartbeat hint to check that the refused names stay out on a fresh post.
const INTERMEDIATE: [usize; 2] = [20, 39];

async fn serve(State(shared): State<Arc<Mutex<Hub>>>, uri: Uri, body: Bytes) -> Response {
    let mut hub = shared.lock().unwrap();
    let data = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(rx) = hub.events.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let events = stream::unfold(rx, |mut rx| async move {
                rx.recv().await?;
                let hint = Event::default()
                    .event("runner")
                    .data(r#"{"kind":"capacity"}"#);
                Some((Ok::<_, Infallible>(hint), rx))
            });
            return Sse::new(events).into_response();
        }
        "/api/v2/runners/desired" => json!({"features":hub.settings["features"]}),
        "/api/v2/config" => hub.settings["config"].clone(),
        "/api/v2/runners/assignments" if uri.query() == Some("burst=true") => {
            hub.settings["guests"].clone()
        }
        "/api/v2/runners/assignments" => hub.settings["primary"].clone(),
        "/api/v2/runner-logins" => json!({"logins":[]}),
        "/api/v2/runner-claude-logins" | "/api/v2/runner-subscription-refreshes" => {
            json!({"refreshes":[]})
        }
        "/api/v2/runner-browser-commands" => json!({"commands":[]}),
        "/api/v2/runners/me/screen/sessions" => json!({"sessions":[]}),
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runners/heartbeat" => {
            let beat: Value = serde_json::from_slice(&body).unwrap();
            let empty = beat["capabilities"] == json!([]);
            hub.beats.push(beat);
            let post = hub.beats.len();
            if !hub.rollback || empty {
                json!({"restart":true})
            } else if post == 1 || INTERMEDIATE.contains(&post) {
                hub.wake.send(()).unwrap();
                json!({"burst_lease":{"confirmed_at_ms":post,"run_seconds":90,"draining":false}})
            } else {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"detail":"body.capabilities: unknown"})),
                )
                    .into_response();
            }
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

async fn exchange(mut settings: Value, rollback: bool) -> Result<Vec<Value>> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let file = root.path().join("runner.json");
    settings["local"]["url"] = json!(format!("http://{}", listener.local_addr()?));
    std::fs::write(&file, serde_json::to_vec(&settings["local"])?)?;
    let config = Config::open(&file)?;
    let (wake, events) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Hub {
        settings,
        beats: Vec::new(),
        rollback,
        wake,
        events: Some(events),
    }));
    let app = Router::new().fallback(serve).with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let run = supervisor::run(config, false, pending());
    let result = timeout(Duration::from_secs(20), run).await;
    server.abort();
    result??;
    Ok(std::mem::take(&mut shared.lock().unwrap().beats))
}

#[tokio::test]
async fn all_opt_ins_keep_pin_order_through_every_supported_rollback() -> Result<()> {
    let beats = exchange(fixture(), true).await?;
    let mut expected = initial(&[]);
    assert_eq!(beats[0]["capabilities"], json!(expected));
    expected.push("burst_lease_v1");
    assert_eq!(
        expected.len(),
        if cfg!(target_os = "linux") { 41 } else { 38 }
    );
    assert_eq!(beats.len(), expected.len() + 2 + INTERMEDIATE.len());
    assert_eq!(beats[1]["capabilities"], json!(expected));
    let mut post = 2;
    for position in ROLLBACK {
        let name = PIN[position - 1];
        let Some(index) = expected.iter().position(|&item| item == name) else {
            continue;
        };
        expected.remove(index);
        assert_eq!(beats[post]["capabilities"], json!(expected), "drop {name}");
        post += 1;
        if INTERMEDIATE.contains(&post) {
            assert_eq!(beats[post]["capabilities"], json!(expected), "fresh post");
            post += 1;
        }
    }
    assert!(expected.is_empty());
    assert_eq!(post, beats.len());
    Ok(())
}

#[tokio::test]
async fn disabling_one_gate_preserves_every_unrelated_offer() -> Result<()> {
    // Each path changes one input from the all-enabled case. Positions
    // refer to the pin even when a platform omitted earlier names.
    let cases: &[(&str, Value, &[usize])] = &[
        (
            "/local/integrations/profile_logins",
            json!(false),
            &[6, 7, 8, 30, 34],
        ),
        ("/local/integrations/claude_login", json!("true"), &[9]),
        (
            "/local/integrations/inbox_rewrites",
            json!(false),
            &[13, 14],
        ),
        ("/local/integrations/attempt_grants", json!(false), &[15]),
        (
            "/local/integrations/antigravity_plan",
            json!(false),
            &[30, 34],
        ),
        (
            "/local/integrations/accounts/disabled",
            json!(["antigravity"]),
            &[30, 34],
        ),
        ("/local/screen", json!(false), &[36]),
        ("/local/integrations/screen_fixture", json!(false), &[36]),
        ("/features/screen_v1", json!(false), &[36]),
        ("/local/integrations/browser_fixture", json!("true"), &[37]),
        (
            "/local/integrations/browser_exit_fixture",
            json!("true"),
            &[17],
        ),
        (
            "/local/integrations/model_exit_fixture",
            json!("true"),
            &[29, 31, 32],
        ),
        ("/features/readiness_browser", json!(false), &[]),
        ("/config/computer_logins_v1", json!(false), &[39]),
        ("/primary/0/computer_logins_v1", json!(false), &[39]),
        ("/guests/0/computer_logins_v1", json!(false), &[39]),
        ("/features/readiness_compute_jobs", json!(false), &[40]),
        (
            "/local/integrations/compute_jobs_v2/docker_access",
            json!(true),
            &[40],
        ),
    ];
    for &(path, ref value, missing) in cases {
        let mut settings = fixture();
        *settings.pointer_mut(path).unwrap() = value.clone();
        let beats = exchange(settings, false).await?;
        assert_eq!(beats.len(), 1, "{path}");
        let expected = initial(missing);
        assert_eq!(beats[0]["capabilities"], json!(expected), "{path}");
        let ready = &beats[0]["readiness"];
        assert_eq!(
            ready["screen"]["available"] == true,
            expected.contains(&"screen_v1"),
            "{path}"
        );
        assert_eq!(
            ready.get("computer_profile").is_some(),
            expected.contains(&"computer_logins_v1"),
            "{path}"
        );
        if path == "/features/readiness_browser" {
            assert!(ready.get("browser").is_none());
        } else {
            assert_eq!(ready["browser"]["chrome"], expected.contains(&"browser_v1"));
        }
        if path == "/features/readiness_compute_jobs" {
            assert!(ready.get("compute").is_none());
            assert!(beats[0].get("compute_running").is_none());
        } else if cfg!(target_os = "linux") {
            assert_eq!(
                ready["compute"]["plain"],
                expected.contains(&"compute_jobs_v2")
            );
        }
    }
    Ok(())
}
