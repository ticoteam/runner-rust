//! Fallback after a tool, a failed session save, and side sessions across
//! turns. Each claim runs in a new process over one temporary session store.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use rusqlite::Connection;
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
    started: Vec<Value>,
    events: Vec<Value>,
    results: Vec<Value>,
}

async fn handle(
    State(state): State<Arc<Mutex<Turn>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut turn = state.lock().unwrap();
    let route: Vec<_> = path.split('/').collect();
    Json(match route.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":turn.claim.take()}),
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => {
            turn.started.push(body["thread_id"].clone());
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], turn.events.len() + 1);
                turn.events.push(event.clone());
            }
            json!({"ack_seq":turn.events.len()})
        }
        ["attempts", _, "complete"] => {
            assert_eq!(body["last_seq"], turn.events.len());
            turn.results.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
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
                get(|| async { Json(json!({"features":{"run_session":true}})) }),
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
            json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
        )?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            root,
            state,
            server,
        })
    }

    /// Every claim starts once and completes once, whatever happens locally.
    async fn run(&self, row: Value) -> Result<Turn> {
        self.run_with_starts(row, 1).await
    }

    async fn run_with_starts(&self, row: Value, starts: usize) -> Result<Turn> {
        *self.state.lock().unwrap() = Turn {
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
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let turn = std::mem::take(&mut *self.state.lock().unwrap());
        assert!(turn.claim.is_none());
        assert_eq!((turn.started.len(), turn.results.len()), (starts, 1));
        Ok(turn)
    }

    // Between runner processes advance only the synthetic login's reset time.
    // The session database, job and provider identities stay untouched.
    fn expire_primary_limit(&self) -> Result<()> {
        let state = self.root.path().join("runner-state");
        for entry in std::fs::read_dir(state)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with("accounts-")
                || !entry.file_type()?.is_dir()
            {
                continue;
            }
            let path = entry.path().join("snapshot.json");
            let mut snapshot: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
            let rows = snapshot["rows"].as_array_mut().unwrap();
            let login = rows
                .iter_mut()
                .find(|r| r["login"]["runtime"] == "codex")
                .unwrap();
            assert!(
                login["state"]["limited_until"].as_i64().unwrap() > chrono::Utc::now().timestamp()
            );
            login["state"]["limited_until"] = json!(chrono::Utc::now().timestamp() - 1);
            std::fs::write(path, serde_json::to_vec(&snapshot)?)?;
            return Ok(());
        }
        anyhow::bail!("no persisted primary quota")
    }

    fn database(&self) -> Result<Connection> {
        Ok(Connection::open(
            self.root.path().join("runner-state/continuity.sqlite"),
        )?)
    }

    fn threads(&self, side: bool) -> Result<Vec<String>> {
        let db = self.database()?;
        let busy: i64 = db.query_row(
            "SELECT count(*) FROM bindings WHERE owner IS NOT NULL OR proposal IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(busy, 0, "a finished turn still owns a session");
        let mut query =
            db.prepare("SELECT thread FROM bindings WHERE side=?1 AND thread IS NOT NULL")?;
        let rows = query.query_map([side], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn thread(&self, side: bool) -> Result<String> {
        let mut threads = self.threads(side)?;
        assert_eq!(threads.len(), 1, "expected one saved session");
        Ok(threads.remove(0))
    }
}

impl Turn {
    fn result(&self) -> &Value {
        &self.results[0]
    }

    fn count(&self, kind: &str) -> usize {
        self.events.iter().filter(|e| e["kind"] == kind).count()
    }

    fn moves(&self) -> usize {
        self.events
            .iter()
            .filter(|e| e["kind"] == "diagnostic" && e["payload"]["fallback"].is_string())
            .count()
    }

    fn unsaved(&self) -> usize {
        self.events
            .iter()
            .filter(|e| e["kind"] == "diagnostic")
            .filter_map(|e| e["payload"]["text"].as_str())
            .filter(|text| text.contains("could not be saved on this computer"))
            .count()
    }

    fn replied(&self, fallback: Option<&str>) {
        let result = self.result();
        assert_eq!(result["outcome"], "completed", "{result}");
        assert_eq!(result["text"], "Synthetic reply");
        assert_eq!(result["fallback"].as_str(), fallback);
        assert_eq!(self.moves(), usize::from(fallback.is_some()));
    }

    fn session(&self, kind: &str, why: Option<&str>) {
        assert_eq!(
            self.result()["session"],
            json!({"kind":kind,"why":why,"detail":null})
        );
    }
}

fn claim(id: &str, config: &Value) -> Value {
    json!({"id":id,"job_id":format!("job-{id}"),"bot":"ops","lane":"task:work",
        "lease_seconds":60,"session_epoch":0,"conversation":{"id":"room","kind":"task"},
        "task":{"id":"work","title":"Synthetic","checkpoint":"checkpoint for synthetic task"},
        "message":{"id":id,"from_actor":"human:test","body":"next question"},"config":config})
}

fn codex(case: &str) -> Value {
    json!({"runtime":"codex","model":"primary","synthetic_case":case})
}

fn with_side(case: &str, model: &str) -> Value {
    let mut config = codex(case);
    config["fallback"] = json!({"harness":"pi","model":model});
    config
}

/// Skip the primary as if the hub had recorded its login's quota.
fn held(mut config: Value) -> Value {
    config["primary_held"] = json!("2099-01-01T00:00:00Z");
    config
}

#[tokio::test]
async fn a_tool_before_the_limit_ends_the_turn_and_a_notice_does_not() -> Result<()> {
    for route in [
        json!({"fallback":{"harness":"claude","model":"side"}}),
        json!({"fallback_models":[{"runtime":"claude","model":"side"}]}),
    ] {
        for (case, acted) in [("tool-then-limit", true), ("text-then-limit", false)] {
            let mut config = codex(case);
            for (key, value) in route.as_object().unwrap() {
                config[key] = value.clone();
            }
            let turn = Fixture::new().await?.run(claim("turn", &config)).await?;
            assert_eq!(turn.count("tool"), usize::from(acted), "{case} {route}");
            if acted {
                let result = turn.result();
                assert_eq!(result["outcome"], "failed", "{result}");
                assert_eq!(result["limited"], true);
                assert!(result.get("fallback").is_none(), "{result}");
                assert_eq!(turn.moves(), 0);
            } else {
                turn.replied(Some("claude"));
            }
        }
    }
    Ok(())
}

const CONFIRM: &str = "CREATE TRIGGER refuse_thread BEFORE UPDATE OF thread ON bindings
    WHEN NEW.thread IS NOT NULL AND NEW.owner IS NOT NULL
    BEGIN SELECT RAISE(FAIL, 'synthetic save failure'); END;";
const FINAL: &str = "CREATE TRIGGER refuse_proposal BEFORE UPDATE OF proposal ON bindings
    WHEN NEW.proposal IS NOT NULL
    BEGIN SELECT RAISE(FAIL, 'synthetic save failure'); END;";

#[tokio::test]
async fn a_finished_turn_survives_each_failed_session_save_without_a_replay() -> Result<()> {
    let mut config = codex("ok");
    config["fallback"] = json!({"harness":"claude","model":"side"});
    for (triggers, failures, next) in [
        (vec![CONFIRM], 1, "resumed"),
        // The confirmed thread was saved before the final write failed.
        (vec![FINAL], 1, "resumed"),
        (vec![CONFIRM, FINAL], 2, "new"),
    ] {
        let fixture = Fixture::new().await?;
        // Create the store in another task's room.
        let mut seed = claim("seed", &config);
        seed["task"]["id"] = json!("seed");
        fixture.run(seed).await?.replied(None);
        fixture.database()?.execute_batch(&triggers.concat())?;

        let turn = fixture.run(claim("unsaved", &config)).await?;
        turn.replied(None);
        assert_eq!(turn.unsaved(), failures);
        let finals = turn
            .events
            .iter()
            .filter(|e| e["kind"] == "message" && e["payload"]["final"] == true)
            .count();
        assert_eq!(finals, 1);

        fixture.database()?.execute_batch(
            "DROP TRIGGER IF EXISTS refuse_thread; DROP TRIGGER IF EXISTS refuse_proposal;",
        )?;
        let turn = fixture.run(claim("after", &config)).await?;
        turn.replied(None);
        assert_eq!(turn.unsaved(), 0);
        assert_eq!(turn.result()["session"]["kind"], next);
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_save_on_either_hop_keeps_the_fallback_answer() -> Result<()> {
    let config = with_side("limit", "side");
    for side in [false, true] {
        let fixture = Fixture::new().await?;
        let mut seed = claim("seed", &codex("ok"));
        seed["task"]["id"] = json!("seed");
        fixture.run(seed).await?.replied(None);
        fixture.database()?.execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE UPDATE OF proposal ON bindings
             WHEN NEW.proposal IS NOT NULL AND NEW.side={}
             BEGIN SELECT RAISE(FAIL, 'synthetic save failure'); END;",
            u8::from(side)
        ))?;
        let turn = fixture.run(claim("unsaved", &config)).await?;
        turn.replied(Some("pi"));
        assert_eq!(turn.unsaved(), 1);
        assert_eq!(fixture.threads(true)?.len(), usize::from(!side));

        fixture.database()?.execute_batch("DROP TRIGGER refuse;")?;
        let turn = fixture.run(claim("after", &config)).await?;
        turn.replied(Some("pi"));
        if side {
            turn.session("new", Some("fallback_side"));
            let turn = fixture.run(claim("again", &config)).await?;
            turn.replied(Some("pi"));
            turn.session("resumed", None);
        } else {
            turn.session("resumed", None);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_task_keeps_one_side_session_per_fallback_model() -> Result<()> {
    let fixture = Fixture::new().await?;
    let first = fixture.run(claim("primary", &codex("ok"))).await?;
    first.replied(None);
    let primary = fixture.thread(false)?;

    let mut threads = Vec::new();
    for (id, model, kind) in [
        ("a1", "side-a", "new"),
        ("a2", "side-a", "resumed"),
        ("b1", "side-b", "new"),
        ("a3", "side-a", "resumed"),
    ] {
        let row = claim(id, &held(with_side("ok", model)));
        let turn = fixture.run(row).await?;
        turn.replied(Some("pi"));
        turn.session(kind, (kind == "new").then_some("fallback_side"));
        let thread = turn.started[0].as_str().unwrap().to_owned();
        assert!(fixture.threads(true)?.contains(&thread), "{id}");
        threads.push(thread);
        assert_eq!(fixture.thread(false)?, primary, "{id}");
    }
    assert_eq!(threads[0], threads[1]);
    assert_eq!(threads[0], threads[3]);
    assert_ne!(threads[0], threads[2]);
    assert!(!threads.contains(&primary));
    assert_eq!(fixture.threads(true)?.len(), 2);

    let last = fixture.run(claim("return", &codex("ok"))).await?;
    last.replied(None);
    last.session("resumed", None);
    assert_eq!(last.started[0], primary);
    Ok(())
}

#[tokio::test]
async fn a_limit_mid_turn_resumes_the_side_session_a_held_turn_used() -> Result<()> {
    let fixture = Fixture::new().await?;
    let config = with_side("limit", "side");
    let first = fixture.run(claim("held", &held(config.clone()))).await?;
    first.replied(Some("pi"));
    first.session("new", Some("fallback_side"));
    let side = fixture.thread(true)?;
    assert_eq!(first.started[0], side);

    let limited = fixture.run(claim("limited", &config)).await?;
    limited.replied(Some("pi"));
    limited.session("resumed", None);
    let primary = fixture.thread(false)?;

    // While the hold lasts, admission starts on the side thread directly.
    let waiting = fixture.run(claim("waiting", &config)).await?;
    waiting.replied(Some("pi"));
    assert_eq!(waiting.started[0], side);
    assert_eq!(fixture.thread(false)?, primary);
    fixture.expire_primary_limit()?;
    // The primary starts from its own thread and hits the limit again.
    let again = fixture.run(claim("again", &config)).await?;
    again.replied(Some("pi"));
    again.session("resumed", None);
    assert_eq!(again.started[0], primary);
    assert_eq!(fixture.thread(false)?, primary);
    assert_eq!(fixture.thread(true)?, side);
    Ok(())
}

#[tokio::test]
async fn compacting_first_replaces_only_the_side_session() -> Result<()> {
    let fixture = Fixture::new().await?;
    let config = with_side("limit", "side");
    fixture
        .run(claim("one", &config))
        .await?
        .replied(Some("pi"));
    let primary = fixture.thread(false)?;
    let old = fixture.thread(true)?;

    let mut compact = held(config.clone());
    compact["compact_first"] = json!(true);
    let turn = fixture.run(claim("compact", &compact)).await?;
    turn.replied(Some("pi"));
    turn.session("new", Some("fallback_side"));
    let replacement = fixture.thread(true)?;
    assert_ne!(replacement, old);
    assert_eq!(fixture.thread(false)?, primary);

    fixture.expire_primary_limit()?;
    let turn = fixture.run(claim("next", &config)).await?;
    turn.replied(Some("pi"));
    turn.session("resumed", None);
    assert_eq!(fixture.thread(true)?, replacement);
    assert_eq!(turn.started[0], primary);
    Ok(())
}

#[tokio::test]
async fn a_lost_cleared_or_chat_side_session_starts_again_as_a_fallback() -> Result<()> {
    // The provider refuses the saved thread. Codex runs aside directly, so its
    // fixture can also check the replacement prompt and its checkpoint.
    let fixture = Fixture::new().await?;
    let mut aside = codex("resume-absent");
    aside["task_model_fallback"] = json!(true);
    let first = fixture.run(claim("first", &aside)).await?;
    first.replied(None);
    first.session("new", Some("fallback_side"));
    let lost = fixture.thread(true)?;
    let turn = fixture.run(claim("refused", &aside)).await?;
    turn.replied(None);
    turn.session("new", Some("fallback_side"));
    assert_ne!(fixture.thread(true)?, lost);
    assert!(fixture.threads(false)?.is_empty());

    // Clear removes it. Without a Clear the same turn would resume.
    let fixture = Fixture::new().await?;
    let config = held(with_side("ok", "side"));
    fixture
        .run(claim("before", &config))
        .await?
        .replied(Some("pi"));
    let old = fixture.thread(true)?;
    let mut clear = claim("cleared", &config);
    clear["session_epoch"] = json!(1);
    let turn = fixture.run(clear).await?;
    turn.replied(Some("pi"));
    turn.session("new", Some("fallback_side"));
    assert_ne!(fixture.thread(true)?, old);

    // A chat never keeps its side session.
    let fixture = Fixture::new().await?;
    for id in ["chat-one", "chat-two"] {
        let mut chat = claim(id, &config);
        chat["lane"] = json!("main");
        chat["conversation"] = json!({"id":"room"});
        chat.as_object_mut().unwrap().remove("task");
        let turn = fixture.run(chat).await?;
        turn.replied(Some("pi"));
        turn.session("new", Some("fallback_side"));
        assert!(fixture.threads(true)?.is_empty());
    }
    Ok(())
}

async fn gateway_before_launch(side: bool) -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut config = with_side("normal", "tico-fixture");
    if side {
        config = held(config);
    }
    config["gateway_ready"] = json!(true);
    config["max_run_minutes"] = json!(2880);
    for (id, age, launches) in [("expired", 172_800, 0), ("live", 82_800, 1)] {
        config["synthetic_integrations"] = json!({"gateway":true,"gateway_age_seconds":age});
        let turn = fixture
            .run_with_starts(claim(id, &config), launches)
            .await?;
        let diagnosed = |phrase: &str| {
            turn.events.iter().any(|row| {
                row["kind"] == "diagnostic"
                    && row["payload"]["text"]
                        .as_str()
                        .is_some_and(|t| t.contains(phrase))
            })
        };
        assert!(diagnosed("24 hours from when it received its key"));
        if launches == 1 {
            turn.replied(side.then_some("pi"));
        } else if side {
            assert_eq!(turn.result()["outcome"], "failed");
            assert!(
                turn.events
                    .iter()
                    .any(|row| row["payload"]["fallback"] == "pi")
            );
            assert!(diagnosed("fallback harness interrupted"));
        } else {
            assert_eq!(turn.result()["outcome"], "interrupted");
            assert!(
                turn.events
                    .iter()
                    .any(|row| row["payload"]["error"] == "Tico Gateway run time limit reached")
            );
            assert_eq!(turn.moves(), 0);
        }
        let log = std::fs::read_to_string(fixture.root.path().join("runner-state/flight.ndjson"))?;
        let rows = log
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let turns = rows
            .iter()
            .filter(|r| r["attempt"] == id)
            .collect::<Vec<_>>();
        assert_eq!(turns.len(), 1);
        let phases = &turns[0]["phases"];
        assert!(phases.get("claimed").is_some());
        assert_eq!(phases.get("harness_spawned").is_some(), launches == 1);
    }
    Ok(())
}

#[tokio::test]
async fn expired_gateway_primary_is_refused_before_its_harness_starts() -> Result<()> {
    gateway_before_launch(false).await
}

#[tokio::test]
async fn expired_gateway_fallback_is_refused_before_its_harness_starts() -> Result<()> {
    gateway_before_launch(true).await
}

#[tokio::test]
async fn mismatched_harness_never_starts_a_provider_or_fallback() -> Result<()> {
    let fixture = Fixture::new().await?;
    for (id, runtime, harness) in [
        ("legacy", "gemini", "antigravity"),
        ("wrong", "codex", "claude"),
    ] {
        let mut config = with_side("normal", "side");
        config["runtime"] = json!(runtime);
        config["harness"] = json!(harness);
        let turn = fixture.run_with_starts(claim(id, &config), 0).await?;
        assert_eq!(turn.result()["outcome"], "interrupted");
        assert_eq!(turn.moves(), 0);
        assert!(turn.events.iter().any(|event| {
            event["kind"] == "error"
                && event["payload"]["error"]
                    .as_str()
                    .is_some_and(|text| text.contains("harness and runtime differ"))
        }));
    }
    let log = std::fs::read_to_string(fixture.root.path().join("runner-state/flight.ndjson"))?;
    let rows = log
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    for id in ["legacy", "wrong"] {
        let row = rows
            .iter()
            .find(|r| r["attempt"] == id)
            .expect("missing turn");
        assert!(row["phases"].get("harness_started").is_none());
        assert!(row["phases"].get("harness_spawned").is_none());
    }
    Ok(())
}
