//! Run the synthetic executable against a loopback call. Only uploaded speech
//! advances the hub script, so the child must really make progress.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, sync::Notify, time::timeout};

#[derive(Default)]
struct Hub {
    claim: Option<Value>,
    started: usize,
    complete: Option<Value>,
    keys: HashSet<String>,
    phases: Vec<String>,
    rows: Vec<Value>,
    repeated: bool,
    lose: bool,
    wake: Arc<Notify>,
}

impl Hub {
    fn turn(&mut self, phase: &str) -> Value {
        let seen = |id: &str, kind: &str| {
            self.rows
                .iter()
                .any(|row| row["kind"] == kind && row["payload"]["voice_turn"] == id)
        };
        let (id, text) = if seen("end", "delta") {
            return json!({"closed":true});
        } else if seen("second", "message") {
            ("end", "Stall")
        } else if seen("revoked", "delta") {
            ("second", "Ask instead")
        } else if seen("first", "message") && self.repeated {
            ("revoked", "Stall")
        } else {
            self.repeated |= phase == "voice=ready" && seen("first", "message");
            ("first", "Hello")
        };
        json!({"turn":{"id":id,"text":text,"notes":"synthetic context"}})
    }
}

type Shared = Arc<Mutex<Hub>>;

async fn post_to_hub(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Value>,
) -> Response {
    let mut hub = shared.lock().unwrap();
    let payload = match path.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":hub.claim.take()}),
        "attempts/demo/start-place" => json!({"reserved":true}),
        "attempts/demo/started" => {
            hub.started += 1;
            json!({"started":true})
        }
        "attempts/demo/inputs" => {
            let phase = uri.query().unwrap();
            let key = headers["idempotency-key"].to_str().unwrap();
            assert!(key.starts_with("voice-input:"));
            assert!(hub.keys.insert(key.to_owned()));
            assert!(matches!(phase, "voice=busy" | "voice=ready"));
            assert_eq!(hub.started, 1);
            assert_eq!(body, json!({}));
            hub.phases.push(phase.into());
            if hub.lose {
                return (StatusCode::CONFLICT, Json(json!({"code":"stale_lease"}))).into_response();
            }
            json!({"call_voice":hub.turn(phase)})
        }
        "attempts/demo/events" => {
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], hub.rows.len() + 1);
                if row["payload"]["text"] == "Waiting" {
                    hub.wake.notify_one();
                }
                hub.rows.push(row.clone());
            }
            json!({"ack_seq":hub.rows.len()})
        }
        "attempts/demo/renew" => json!({"lease_seconds":60}),
        "attempts/demo/complete" => {
            assert_eq!(body["last_seq"], hub.rows.len());
            assert!(hub.complete.replace(body).is_none());
            json!({"accepted":true})
        }
        _ => json!({}),
    };
    Json(payload).into_response()
}

async fn exercise(runtime: &str, grant: bool, lose: bool) -> Result<Hub> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    let subscription = json!({"id":"fixture","revision":1,"runtime":runtime});
    let mut registered = subscription.clone();
    registered["active"] = json!(true);
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1,
            "integrations":{"accounts":{"subscriptions":[registered]}}})
        .to_string(),
    )?;
    let mut claim = json!({"id":"demo","bot":"speaker","lane":"call","lease_seconds":60,
        "conversation":{"id":"room"},"run_header":"Synthetic header",
        "config":{"runtime":runtime,"model":"synthetic","synthetic_case":"voice"},
        "message":{"sender_id":"keeper","body":"Private primer\n\nWarm up",
            "refs":{"live_meeting":{"voice_call":"session"}}}});
    if grant {
        claim["subscriptions"] = json!([subscription]);
    }
    let shared = Arc::new(Mutex::new(Hub {
        claim: Some(claim),
        lose,
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(post_to_hub))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route("/api/v2/runners/assignments", get(|| async { Json(json!([])) }))
        .route("/api/v2/runners/me/events", get(|State(shared): State<Shared>| async move {
            let wake = shared.lock().unwrap().wake.clone();
            wake.notified().await;
            "event: runner\ndata: {\"kind\":\"voice_inputs\",\"attempt_id\":\"demo\",\"call_id\":\"session\"}\n\n"
        }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(20),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    let output = output??;
    ensure!(output.status.success(), "unexpected runner exit");
    let state = std::mem::take(&mut *shared.lock().unwrap());
    Ok(state)
}

#[tokio::test]
async fn resident_codex_and_claude_replace_questions_and_close_mid_reply() -> Result<()> {
    for runtime in ["codex", "claude"] {
        let hub = exercise(runtime, true, false).await?;
        assert_eq!(hub.started, 1);
        assert_eq!(hub.phases[0], "voice=busy");
        assert!(hub.repeated);
        let body = hub.complete.unwrap();
        assert_eq!(body["outcome"], "completed");
        assert_eq!(body["text"], "");
        let mut messages = Vec::new();
        let mut deltas = Vec::<(String, String)>::new();
        for row in hub.rows {
            let payload = &row["payload"];
            match row["kind"].as_str() {
                Some("status") => assert!(payload["waiting"].is_string()),
                Some("message") => {
                    assert_eq!(payload["final"], true);
                    assert_eq!(payload["text"], "Synthetic reply");
                    assert_eq!(payload["model"].is_string(), runtime == "claude");
                    for key in ["poll_ms", "first_frame_ms", "first_text_ms"] {
                        assert!(payload["timing"][key].is_number());
                    }
                    messages.push(payload["voice_turn"].as_str().unwrap().to_owned());
                }
                Some("delta") => {
                    let id = payload["voice_turn"].as_str().unwrap();
                    if deltas.last().is_none_or(|(last, _)| last != id) {
                        deltas.push((id.to_owned(), String::new()));
                    }
                    deltas
                        .last_mut()
                        .unwrap()
                        .1
                        .push_str(payload["text"].as_str().unwrap());
                }
                _ => panic!("unexpected event in voice transcript"),
            }
        }
        assert_eq!(messages, ["first", "second"]);
        let spoken: Vec<_> = deltas
            .iter()
            .map(|(id, s)| (id.as_str(), s.trim()))
            .collect();
        assert_eq!(
            spoken,
            [
                ("first", "Synthetic reply"),
                ("revoked", "Waiting"),
                ("second", "Synthetic reply"),
                ("end", "Waiting"),
            ]
        );
    }
    Ok(())
}

#[tokio::test]
async fn voice_requires_a_subscription_and_lease_loss_fences_completion() -> Result<()> {
    for (runtime, granted) in [("codex", false), ("pi", true)] {
        let hub = exercise(runtime, granted, false).await?;
        assert_eq!(hub.started, 0);
        assert!(hub.phases.is_empty());
        assert!(
            hub.complete.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("subscription")
        );
    }
    let lost = exercise("codex", true, true).await?;
    assert_eq!(lost.started, 1);
    assert_eq!(lost.phases, ["voice=busy"]);
    assert!(lost.complete.is_none());
    Ok(())
}
