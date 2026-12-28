//! Give each managed claim a new process and the same temporary session store.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Turn {
    claim: Option<Value>,
    offers: Value,
    started: Value,
    updates: Vec<Value>,
    events: Vec<Value>,
    frames: Vec<Value>,
    result: Value,
    followup: bool,
    acks: usize,
}

async fn handle(
    State(state): State<Arc<Mutex<Turn>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut turn = state.lock().unwrap();
    let route: Vec<_> = path.split('/').collect();
    Json(match route.as_slice() {
        ["runners", "heartbeat"] => {
            turn.offers = body["capabilities"].clone();
            json!({"turns_at_once":1})
        }
        ["jobs", "claim"] => {
            let offers = turn.offers.as_array().expect("heartbeat before claim");
            for name in ["fork_session_v1", "fresh_session_v1", "source_continue_v1"] {
                assert!(offers.contains(&json!(name)), "missing {name}");
            }
            json!({"attempt":turn.claim.take()})
        }
        ["attempts", _, "started"] => {
            assert!(turn.started.is_null());
            turn.started = body["thread_id"].clone();
            json!({"started":true})
        }
        ["attempts", _, "thread"] => {
            assert!(turn.started.is_string() && turn.result.is_null());
            turn.updates.push(body);
            json!({"accepted":true})
        }
        ["attempts", _, "inputs"] if turn.followup && turn.acks == 0 => {
            json!({"messages":[{"id":"extra","body":"continue"}]})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "inputs", "extra", "ack"] => {
            turn.acks += 1;
            json!({})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], turn.events.len() + 1);
                turn.events.push(event.clone());
            }
            json!({"ack_seq":turn.events.len()})
        }
        ["attempts", _, "capture"] => {
            assert_eq!(body["truncated"], false);
            turn.frames = body["frames"]
                .as_str()
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            json!({})
        }
        ["attempts", _, "complete"] => {
            assert_eq!(body["last_seq"], turn.events.len());
            turn.result = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

fn claim(id: &str, runtime: &str, case: &str) -> Value {
    json!({"id":id,"job_id":"job","bot":"ops","lane":"main","session_epoch":4,
        "conversation":{"id":"room"},"message":{"id":id,"body":"reply","from_actor":"human:test"},
        "config":{"runtime":runtime,"model":"primary","synthetic_case":case,"capture_stream":"on"}})
}

struct Fixture {
    root: TempDir,
    state: Arc<Mutex<Turn>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let state = Arc::new(Mutex::new(Turn::default()));
        let app = Router::new()
            .route("/api/v2/{*path}", post(handle))
            .route(
                "/api/v2/runners/desired",
                get(|| async {
                    Json(json!({"features":{"run_session":true,"attempt_thread":true,
                        "source_continue":true,"capacity_continue":true}}))
                }),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        std::fs::write(
            root.path().join("runner.json"),
            json!({"synthetic":true,"url":url,"capacity":1,
                "integrations":{"fast_capacity_fixture":true}})
            .to_string(),
        )?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            root,
            state,
            server,
        })
    }

    async fn run(&self, row: Value) -> Result<Turn> {
        *self.state.lock().unwrap() = Turn {
            followup: row["config"]["synthetic_case"] == "carry",
            claim: Some(row),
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
        ensure!(output.status.success(), "runner failed");
        let turn = std::mem::take(&mut *self.state.lock().unwrap());
        assert!(turn.claim.is_none() && turn.result.is_object());
        Ok(turn)
    }
}

impl Turn {
    fn hosts(&self) -> Vec<&str> {
        self.frames
            .iter()
            .filter_map(|row| row["provider"].as_str())
            .collect()
    }

    fn codex(&self, open: &str) -> Vec<&Value> {
        let requests: Vec<_> = self
            .frames
            .iter()
            .filter(|row| row["dir"] == "out")
            .map(|row| &row["frame"])
            .collect();
        let opens: Vec<_> = requests
            .iter()
            .filter(|f| {
                matches!(
                    f["method"].as_str(),
                    Some("thread/start" | "thread/fork" | "thread/resume")
                )
            })
            .collect();
        assert_eq!(opens.len(), 1);
        assert_eq!(opens[0]["method"], open);
        assert_eq!(
            opens[0]["params"]["threadId"].is_string(),
            open != "thread/start"
        );
        let prompts: Vec<_> = requests
            .into_iter()
            .filter(|f| f["method"] == "turn/start" || f["method"] == "turn/steer")
            .collect();
        assert_eq!(prompts[0]["method"], "turn/start");
        assert_eq!(prompts[0]["params"]["input"][0]["type"], "text");
        prompts
    }

    fn reply(&self) {
        assert_eq!(self.result["outcome"], "completed");
        assert_eq!(self.result["text"], "Synthetic reply");
        assert!(self.events.iter().any(|e| {
            e["kind"] == "message"
                && e["payload"]["final"] == true
                && e["payload"]["text"] == "Synthetic reply"
        }));
    }
}

#[tokio::test]
async fn fresh_and_forked_claims_carry_input_without_replacing_the_parent() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut parent = Value::Null;
    let mut child = Value::Null;
    for (id, method, kind) in [
        ("seed", "thread/start", "new"),
        ("fork", "thread/fork", "new"),
        ("fresh", "thread/start", "new"),
        ("ordinary", "thread/resume", "resumed"),
    ] {
        // Keep the same fixture case throughout, since it participates in the binding.
        let mut row = claim(id, "codex", "carry");
        match id {
            "fork" => row["fork_thread"] = parent.clone(),
            "fresh" => row["fresh_session"] = json!(true),
            _ => {}
        }
        let turn = fixture.run(row).await?;
        assert!(turn.started.is_string());
        assert_eq!(turn.hosts(), ["codex"]);
        let prompts = turn.codex(method);
        assert_eq!(prompts.len(), 3);
        assert_eq!(prompts[1]["method"], "turn/steer");
        assert_eq!(prompts[2]["method"], "turn/start");
        assert_eq!(turn.acks, 1);
        assert!(turn.result.get("undelivered").is_none());
        turn.reply();
        assert_eq!(turn.result["session"]["kind"], kind);
        match id {
            "seed" => parent = turn.started,
            "fork" => {
                assert_eq!(turn.result["session"]["why"], "forked");
                assert_ne!(turn.started, parent);
                child = turn.started;
            }
            "fresh" => {
                assert_eq!(turn.result["session"]["why"], "fresh");
                assert_ne!(turn.started, parent);
                assert_ne!(turn.started, child);
            }
            _ => assert_eq!(turn.started, parent),
        }
    }
    Ok(())
}

#[tokio::test]
async fn first_release_is_saved_and_an_exact_continuation_takes_precedence() -> Result<()> {
    for (field, value, method) in [
        ("fork_thread", json!("external-parent"), "thread/fork"),
        ("fresh_session", json!(true), "thread/start"),
    ] {
        let fixture = Fixture::new().await?;
        let mut initial = claim("first", "codex", "ok");
        initial[field] = value;
        let first = fixture.run(initial).await?;
        assert_eq!(first.codex(method).len(), 1);
        assert!(first.started.is_string());
        assert_ne!(first.started, "external-parent");
        first.reply();

        let mut next = claim("second", "codex", "ok");
        next["continue_thread"] = first.started.clone();
        next["fresh_session"] = json!(true);
        next["fork_thread"] = json!("another-parent");
        let exact = fixture.run(next).await?;
        assert_eq!(exact.codex("thread/resume").len(), 1);
        assert_eq!(exact.started, first.started);
        assert_eq!(exact.result["session"]["kind"], "resumed");
        exact.reply();
    }
    Ok(())
}

#[tokio::test]
async fn busy_fallback_reopens_only_for_its_job_while_primary_is_limited() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut row = claim("handoff", "claude", "limit");
    row["config"]["fallback"] = json!({"runtime":"codex","model":"side",
        "reasoning_effort":"high","synthetic_case":"busy-after"});
    let first = fixture.run(row).await?;
    assert_eq!(first.hosts(), ["claude", "codex"]);
    assert_eq!(first.result["outcome"], "failed");
    assert!(first.result.get("primary_limited").is_none());
    assert_eq!(first.result["continues"], true);
    assert_eq!(first.result["fallback"], "codex");
    assert_eq!(
        first.events.iter().filter(|e| e["kind"] == "tool").count(),
        1
    );
    let prompts = first.codex("thread/start");
    assert_eq!(prompts.len(), 6);
    for retry in &prompts[1..] {
        assert_eq!(retry["params"]["input"], json!([]));
    }
    let source = &first.result["source_continuation"];
    assert_eq!(source["runtime"], "codex");
    assert_eq!(source["harness"], "codex");
    assert_eq!(source["model"], "side");
    assert_eq!(source["reasoning_effort"], "high");
    assert_eq!(source["epoch"], json!(["room", 4]));
    assert!(source["profile"].is_string());
    assert!(source["thread_id"].is_string());
    let [confirmed, pending, live] = first.updates.as_slice() else {
        panic!("expected primary confirmation, fallback reservation and source confirmation");
    };
    assert!(confirmed["thread_id"].is_string());
    assert_ne!(confirmed["thread_id"], source["thread_id"]);
    assert_eq!(pending["source_pending"], true);
    assert_eq!(pending["thread_id"], source["thread_id"]);
    assert_eq!(live["thread_id"], source["thread_id"]);
    assert_eq!(&live["source_continuation"], source);

    // Only the hub's saved descriptor identifies the requested provider and thread.
    let mut next = claim("other", "claude", "busy-after");
    next["source_continuation"] = source.clone();
    next["job_id"] = json!("wrong-job");
    let refused = fixture.run(next.clone()).await?;
    assert_eq!(refused.started, source["thread_id"]);
    assert_eq!(refused.result["outcome"], "interrupted");
    assert!(refused.frames.is_empty() && refused.events.is_empty());

    next["id"] = json!("continue");
    next["job_id"] = json!("job");
    let resumed = fixture.run(next).await?;
    assert_eq!(resumed.started, source["thread_id"]);
    assert_eq!(resumed.hosts(), ["codex"]);
    assert_eq!(resumed.codex("thread/resume").len(), 1);
    assert_eq!(resumed.result["session"]["kind"], "resumed");
    assert_eq!(resumed.result["fallback"], "codex");
    assert!(resumed.result.get("continues").is_none());
    resumed.reply();

    // Resuming the side thread must not lift the original login's quota hold.
    let primary = fixture.run(claim("primary", "claude", "limit")).await?;
    assert!(primary.started.is_null() && primary.frames.is_empty());
    assert_eq!(primary.result["outcome"], "interrupted");
    assert_eq!(primary.result["text"], "usage limit reached");
    Ok(())
}
