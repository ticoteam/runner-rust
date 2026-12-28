//! Each claim runs in a new process with the same private temporary store.
//! The fake Codex child also checks the exact first input after recovery.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::Uri,
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Trial {
    claim: Option<Value>,
    question: String,
    fresh: bool,
    phases: Vec<String>,
    thread: Option<Value>,
    rows: Vec<Value>,
    complete: Value,
}

type Shared = Arc<Mutex<Trial>>;

fn stamp() -> String {
    format!("{:x}", Sha256::digest(b"agenda"))
}

async fn hub(
    State(shared): State<Shared>,
    Path(path): Path<String>,
    uri: Uri,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut trial = shared.lock().unwrap();
    Json(match path.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" => json!({"attempt":trial.claim.take()}),
        _ if path.ends_with("/start-place") => json!({"reserved":true}),
        _ if path.ends_with("/started") => {
            assert!(body["thread_id"].is_string());
            assert!(trial.thread.replace(body["thread_id"].clone()).is_none());
            json!({"started":true})
        }
        _ if path.ends_with("/inputs") => {
            assert!(trial.thread.is_some());
            let phase = uri.query().unwrap();
            trial.phases.push(phase.to_owned());
            let state = if phase == "voice=restart" {
                if trial.fresh {
                    json!({"primer":"Fresh primer","notes_stamp":stamp()})
                } else {
                    json!({})
                }
            } else if trial.rows.iter().any(|r| r["kind"] == "message") {
                json!({"closed":true})
            } else {
                json!({"turn":{"id":"q","text":trial.question,"notes":"agenda"}})
            };
            json!({"call_voice":state})
        }
        _ if path.ends_with("/events") => {
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], trial.rows.len() + 1);
                trial.rows.push(event.clone());
            }
            json!({"ack_seq":trial.rows.len()})
        }
        _ if path.ends_with("/renew") => json!({"lease_seconds":60}),
        _ if path.ends_with("/complete") => {
            assert_eq!(body["last_seq"], trial.rows.len());
            assert!(trial.complete.is_null());
            trial.complete = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

struct Call {
    root: tempfile::TempDir,
    shared: Shared,
    server: tokio::task::JoinHandle<()>,
    subscription: Value,
    case: &'static str,
}

impl Drop for Call {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Call {
    async fn new(case: &'static str) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let subscription = json!({"id":"fixture","revision":1,"runtime":"codex"});
        let mut active = subscription.clone();
        active["active"] = json!(true);
        std::fs::write(
            root.path().join("runner.json"),
            json!({"synthetic":true,"url":url,"capacity":1,
                "integrations":{"accounts":{"subscriptions":[active]}}})
            .to_string(),
        )?;
        let shared = Shared::default();
        let app = Router::new()
            .route("/api/v2/{*path}", post(hub))
            .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .with_state(shared.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            root,
            shared,
            server,
            subscription,
            case,
        })
    }

    async fn claim(&self, id: &str, job: &str, question: &str, fresh: bool) -> Result<Trial> {
        let primer = if question == "Cold failure" {
            question
        } else {
            "Warm up"
        };
        let claim = json!({"id":id,"job_id":job,"bot":"speaker","lane":"call","lease_seconds":60,
            "conversation":{"id":"room"},"run_header":"Private header","subscriptions":[self.subscription],
            "config":{"runtime":"codex","model":"synthetic","synthetic_case":self.case},
            "message":{"sender_id":"keeper","body":primer,
                "refs":{"live_meeting":{"voice_call":"demo","notes_stamp":stamp()}}}});
        *self.shared.lock().unwrap() = Trial {
            claim: Some(claim),
            question: question.to_owned(),
            fresh,
            ..Default::default()
        };
        let output = timeout(
            Duration::from_secs(20),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(self.root.path())
                .kill_on_drop(true)
                .arg("--config")
                .arg(self.root.path().join("runner.json"))
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        ensure!(output.status.success(), "unexpected runner exit");
        let trial = std::mem::take(&mut *self.shared.lock().unwrap());
        ensure!(
            trial.thread.is_some() && trial.complete.is_object(),
            "incomplete claim"
        );
        Ok(trial)
    }
}

impl Trial {
    fn interrupted(&self) {
        assert_eq!(self.complete["outcome"], "interrupted");
        assert_eq!(self.complete["yielded"], true);
        assert_eq!(self.complete["text"], "");
        assert!(
            self.rows
                .iter()
                .any(|r| r["kind"] == "error" && r["payload"]["process_exit"] == true)
        );
        assert!(!self.rows.iter().any(|r| r["kind"] == "message"));
    }

    fn replied(&self, first: &str) {
        assert_eq!(self.phases[0], first);
        assert_eq!(self.complete["outcome"], "completed");
        assert_eq!(self.complete["text"], "");
        let replies: Vec<_> = self
            .rows
            .iter()
            .filter(|r| r["kind"] == "message")
            .collect();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["payload"]["voice_turn"], "q");
        assert_eq!(replies[0]["payload"]["text"], "Synthetic reply");
        assert!(
            !self
                .rows
                .iter()
                .any(|r| r["kind"] == "delta" && r["payload"]["voice_turn"] != "q")
        );
    }
}

#[tokio::test]
async fn only_a_completed_primer_survives_and_close_retires_the_call() -> Result<()> {
    let call = Call::new("voice-recovery").await?;
    let cold = call.claim("cold", "job", "Cold failure", false).await?;
    assert_eq!(cold.complete["outcome"], "failed");
    assert!(cold.complete["yielded"].is_null());
    let first = call.claim("first", "job", "Lose child", false).await?;
    first.interrupted();
    assert_ne!(cold.thread, first.thread);
    let other = call.claim("other", "separate", "Continue", false).await?;
    other.replied("voice=busy");
    assert_ne!(other.thread, first.thread);
    let next = call.claim("next", "job", "Continue", false).await?;
    next.replied("voice=busy");
    assert_eq!(next.thread, first.thread);
    let after = call.claim("after", "job", "Continue", false).await?;
    after.replied("voice=busy");
    assert_ne!(after.thread, first.thread);
    Ok(())
}

#[tokio::test]
async fn missing_rollout_requires_a_new_hub_primer() -> Result<()> {
    let call = Call::new("voice-missing").await?;
    let first = call.claim("first", "job", "Lose child", false).await?;
    first.interrupted();
    let refused = call.claim("refused", "job", "Continue", false).await?;
    assert_eq!(refused.phases, ["voice=restart"]);
    assert_eq!(refused.complete["outcome"], "failed");
    let next = call.claim("next", "job", "Continue", true).await?;
    next.replied("voice=restart");
    assert_ne!(next.thread, first.thread);
    Ok(())
}
