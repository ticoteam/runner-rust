//! Provider session parity: pre-start sign-in refusals, fallback attribution,
//! login-switch eviction of kept workers, account read cooldowns, and
//! continuity prompt notes/headroom.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    accounts::{Accounts, READ_COOLDOWN},
    continuity::{self, Plan},
    state::{Config, Store, flight},
    turn::{Control, Engine},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{Notify, watch},
    time::timeout,
};

#[derive(Default)]
struct TurnLog {
    claim: Option<Value>,
    started: Vec<Value>,
    events: Vec<Value>,
    results: Vec<Value>,
    activation_revision: u64,
}

async fn handle(
    State(state): State<Arc<Mutex<TurnLog>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut log = state.lock().unwrap();
    let route: Vec<_> = path.split('/').collect();
    Json(match route.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":log.claim.take()}),
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => {
            log.started.push(body["thread_id"].clone());
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            for event in body["events"].as_array().unwrap() {
                assert_eq!(event["seq"], log.events.len() + 1);
                log.events.push(event.clone());
            }
            json!({"ack_seq":log.events.len()})
        }
        ["attempts", _, "complete"] => {
            assert_eq!(body["last_seq"], log.events.len());
            log.results.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

async fn activation(State(state): State<Arc<Mutex<TurnLog>>>) -> Json<Value> {
    let revision = state.lock().unwrap().activation_revision;
    Json(json!({
        "subscription_activated":true,
        "subscriptions":[{"id":"demo","runtime":"codex","revision":revision}]
    }))
}

struct Fixture {
    root: TempDir,
    state: Arc<Mutex<TurnLog>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(config_extra: Value) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let state = Arc::new(Mutex::new(TurnLog {
            activation_revision: 1,
            ..Default::default()
        }));
        let app = Router::new()
            .route("/api/v2/{*path}", post(handle))
            .route("/api/v2/credential-runtime", get(activation))
            .route(
                "/api/v2/runners/desired",
                get(|| async {
                    Json(json!({"features":{
                        "run_failure":true, "run_session":true, "run_timings":true
                    }}))
                }),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let mut settings = json!({"synthetic":true,"url":url,"capacity":1});
        if let Some(extra) = config_extra.as_object() {
            for (k, v) in extra {
                settings[k] = v.clone();
            }
        }
        std::fs::write(root.path().join("runner.json"), settings.to_string())?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            root,
            state,
            server,
        })
    }

    async fn run_cli(&self, row: Value, expected_starts: usize) -> Result<TurnLog> {
        *self.state.lock().unwrap() = TurnLog {
            claim: Some(row),
            activation_revision: 1,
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
        let log = std::mem::take(&mut *self.state.lock().unwrap());
        assert!(log.claim.is_none());
        assert_eq!(log.started.len(), expected_starts, "{:?}", log.results);
        assert_eq!(log.results.len(), 1);
        Ok(log)
    }
}

fn claim(id: &str, config: Value) -> Value {
    json!({
        "id":id, "job_id":format!("job-{id}"), "bot":"ops", "lane":"task:work",
        "lease_seconds":60, "session_epoch":0, "conversation":{"id":"room","kind":"task"},
        "task":{"id":"work","title":"Synthetic"},
        "message":{"id":id,"from_actor":"human:test","body":"hello"},
        "config":config
    })
}

#[tokio::test]
async fn codex_prestart_auth_refusal_reports_refused_login_without_starting() -> Result<()> {
    let fixture = Fixture::new(json!({})).await?;
    let row = claim(
        "refused-1",
        json!({"runtime":"codex","model":"gpt-5.5","synthetic_case":"signed-out"}),
    );
    let log = fixture.run_cli(row, 0).await?;
    let done = &log.results[0];
    assert_eq!(done["outcome"], "failed", "{done}");
    assert_eq!(done["failure"]["code"], "api_error_401", "{done}");
    assert_eq!(done["failure"]["kind"], "permission_error", "{done}");
    assert!(done.get("retryable").is_none(), "{done}");
    assert!(done.get("fallback").is_none(), "{done}");
    let errors: Vec<_> = log.events.iter().filter(|e| e["kind"] == "error").collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["payload"]["code"], "api_error_401");
    let accounts = Accounts::open(&Config::open(&fixture.root.path().join("runner.json"))?)?;
    assert_eq!(accounts.readiness()["codex"]["authenticated"], "rejected");
    Ok(())
}

#[tokio::test]
async fn codex_prestart_auth_refusal_falls_back_and_acknowledges_once() -> Result<()> {
    let fixture = Fixture::new(json!({})).await?;
    let row = claim(
        "fallback-1",
        json!({
            "runtime":"codex", "model":"gpt-5.5", "synthetic_case":"signed-out",
            "fallback":{"harness":"pi","model":"kimi-k3"}
        }),
    );
    let log = fixture.run_cli(row, 1).await?;
    let done = &log.results[0];
    assert_eq!(done["outcome"], "completed", "{done}");
    assert_eq!(done["fallback"], "pi", "{done}");
    assert_eq!(done["text"], "Synthetic reply");
    let refused_at = log
        .events
        .iter()
        .position(|e| e["kind"] == "error" && e["payload"]["code"] == "api_error_401");
    let moved_at = log.events.iter().position(|e| {
        e["kind"] == "diagnostic"
            && e["payload"]["text"]
                .as_str()
                .is_some_and(|t| t.contains("running this turn on pi"))
    });
    assert!(refused_at.is_some() && refused_at < moved_at);
    Ok(())
}

#[tokio::test]
async fn codex_prestart_refusal_preserved_when_fallback_cannot_start() -> Result<()> {
    for fallback in [
        json!({"harness":"acme-missing","model":"acme-1"}),
        json!({"harness":"codex","model":"other","synthetic_case":"close-before-thread"}),
    ] {
        let fixture = Fixture::new(json!({})).await?;
        let row = claim(
            "broken-fallback",
            json!({
                "runtime":"codex", "model":"gpt-5.5", "synthetic_case":"signed-out",
                "fallback":fallback
            }),
        );
        let log = fixture.run_cli(row, 0).await?;
        let done = &log.results[0];
        assert_eq!(done["outcome"], "failed", "{done}");
        assert_eq!(done["failure"]["code"], "api_error_401", "{done}");
        assert_eq!(done["failure"]["kind"], "permission_error", "{done}");
        assert!(done.get("fallback").is_none(), "{done}");
    }
    Ok(())
}

#[tokio::test]
async fn codex_fallback_prestart_refusal_names_its_own_login() -> Result<()> {
    for held in [true, false] {
        let fixture = Fixture::new(json!({})).await?;
        let mut config = json!({
            "runtime":"pi", "harness":"pi", "model":"kimi-k3",
            "synthetic_case":if held { "ok" } else { "limit" },
            "fallback":{"harness":"codex","model":"gpt-5.5","synthetic_case":"signed-out"}
        });
        if held {
            config["primary_held"] = json!("2099-01-01T00:00:00Z");
        }
        let log = fixture
            .run_cli(claim("fb-401", config), usize::from(!held))
            .await?;
        let done = &log.results[0];
        assert_eq!(done["outcome"], "failed", "{done}");
        assert_eq!(done["fallback"], "codex", "{done}");
        assert_eq!(done["failure"]["code"], "api_error_401", "{done}");
        let hop = log.events.iter().position(|e| {
            e["kind"] == "diagnostic"
                && e["payload"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("running this turn on codex"))
        });
        let refused = log
            .events
            .iter()
            .position(|e| e["kind"] == "error" && e["payload"]["code"] == "api_error_401");
        assert!(hop.is_some() && hop < refused, "{:?}", log.events);
    }
    Ok(())
}

#[tokio::test]
async fn login_switch_and_subscription_revision_evict_kept_workers() -> Result<()> {
    let fixture = Fixture::new(json!({
        "profiles":{"lab":{"share_operator":false,"runtimes":{"codex":true,"claude":true}}},
        "integrations":{"accounts":{
            "subscriptions":[{"id":"demo","runtime":"codex","revision":1,"active":true}]
        }}
    }))
    .await?;
    let config = Config::open(&fixture.root.path().join("runner.json"))?;
    let engine = Engine::new(&config)?;
    let _flight = flight::start(&engine.store);
    flight::set_timings(&engine.store, true);

    let run_one = |id: &str, mut row: Value| {
        let engine = engine.clone();
        let state = fixture.state.clone();
        row["id"] = json!(id);
        row["message"]["id"] = json!(id);
        async move {
            state.lock().unwrap().events.clear();
            state.lock().unwrap().results.clear();
            let control = watch::Sender::new(Control::Run);
            let wake = Arc::new(Notify::new());
            engine.run(row, control, wake, false).await?;
            let done = state.lock().unwrap().results.pop().unwrap();
            assert_eq!(done["outcome"], "completed", "{done}");
            Ok::<_, anyhow::Error>(done["timings"]["warm"].as_bool().unwrap_or(false))
        }
    };

    // Part 1: Profile login identity change underneath a kept Claude worker.
    let claude_turn = json!({
        "id":"c1", "job_id":"job-c", "bot":"ops", "lane":"main",
        "lease_seconds":60, "session_epoch":0, "profile":"lab",
        "conversation":{"id":"claude-room"},
        "message":{"id":"c1","from_actor":"human:test","body":"hello"},
        "config":{"runtime":"claude","model":"fixture","synthetic_case":"plan-resume"}
    });
    assert!(!run_one("c1", claude_turn.clone()).await?);
    assert!(run_one("c2", claude_turn.clone()).await?);
    let now = chrono::Utc::now().timestamp();
    let first_id = json!({"loggedIn":true,"email":"one@example.test"});
    assert!(
        engine
            .accounts
            .start_reading("lab", "claude")?
            .finish(&first_id, &[], now)?
    );
    // First identification preserves generation; next turn still reuses warm worker.
    assert!(run_one("c3", claude_turn.clone()).await?);
    // Switching to another account bumps generation and evicts the kept Claude.
    let next_id = json!({"loggedIn":true,"email":"two@example.test"});
    assert!(
        engine
            .accounts
            .start_reading("lab", "claude")?
            .finish(&next_id, &[], now)?
    );
    assert!(!run_one("c4", claude_turn).await?);

    // Part 2: Subscription revision bump underneath a kept Codex worker.
    let codex_turn = json!({
        "id":"x1", "job_id":"job-x", "bot":"ops", "lane":"main",
        "lease_seconds":60, "session_epoch":0,
        "subscriptions":[{"id":"demo","runtime":"codex","activate":true}],
        "conversation":{"id":"codex-room"},
        "message":{"id":"x1","from_actor":"human:test","body":"hello"},
        "config":{"runtime":"codex","model":"gpt-5.5","synthetic_case":"ok"}
    });
    assert!(!run_one("x1", codex_turn.clone()).await?);
    assert!(run_one("x2", codex_turn.clone()).await?);
    engine.accounts.refresh("codex", "demo", 2, true)?;
    fixture.state.lock().unwrap().activation_revision = 2;
    assert!(!run_one("x3", codex_turn).await?);

    engine.reap(&["c4".into(), "x3".into()]);
    Ok(())
}

#[test]
fn account_plan_join_read_tracking_and_failed_read_cooldown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("runner.json");
    std::fs::write(
        &path,
        json!({
            "synthetic":true, "url":"http://127.0.0.1:11001",
            "profiles":{"lab":{"share_operator":false,"runtimes":{"codex":true}}}
        })
        .to_string(),
    )?;
    let accounts = Accounts::new(&Config::open(&path)?)?;
    let now = 1_800_000_000_i64;
    let lease = accounts.choose_at(&json!({"profile":"lab"}), &json!({"runtime":"codex"}), now)?;
    lease.try_record_at(
        &json!({"kind":"rate_limits","window_minutes":300,"used_percent":10,"plan_type":"plus"}),
        now,
    )?;
    let bogus = json!({
        "kind":"rate_limits", "window_minutes":300,
        "used_percent":12, "plan_type":"sk-proj-0123456789"
    });
    lease.try_record_at(&bogus, now)?;
    // A turn's plan never counts as an account read.
    assert_eq!(accounts.read_checked_at("lab", "codex")?, None);
    assert_eq!(
        accounts.readiness_at(now)["codex"]["profiles"]["lab"]["account"]["plan"],
        "plus"
    );

    // Single-flight read claim blocks an overlapping probe.
    let first = accounts
        .claim_read("lab", "codex", now)?
        .expect("first read starts");
    assert!(accounts.claim_read("lab", "codex", now)?.is_none());
    // Dropping without answering simulates a failed read: cooldown applies.
    drop(first);
    assert_eq!(accounts.read_checked_at("lab", "codex")?, None);
    assert!(accounts.claim_read("lab", "codex", now + 1)?.is_none());
    let before = now + READ_COOLDOWN - 1;
    assert!(accounts.claim_read("lab", "codex", before)?.is_none());

    // Once READ_COOLDOWN elapses, the next read runs and preserves the turn's plan.
    let retry_at = now + READ_COOLDOWN;
    let retry = accounts
        .claim_read("lab", "codex", retry_at)?
        .expect("read retries after cooldown");
    let dev = json!({"account":{"type":"chatgpt","email":"dev@example.test"}});
    assert!(retry.finish(&dev, &[], retry_at)?);
    assert_eq!(accounts.read_checked_at("lab", "codex")?, Some(retry_at));
    let acct = &accounts.readiness_at(retry_at)["codex"]["profiles"]["lab"]["account"];
    assert_eq!(acct["email"], "dev@example.test");
    assert_eq!(acct["plan"], "plus");

    // Signing out clears read_checked_at and the cooldown so a new sign-in reads at once.
    let signed_out = json!({"account":null,"requiresOpenaiAuth":true});
    let out = accounts
        .start_reading("lab", "codex")?
        .finish(&signed_out, &[], retry_at + 1)?;
    assert!(out);
    assert_eq!(accounts.read_checked_at("lab", "codex")?, None);
    let immediate = accounts
        .claim_read("lab", "codex", retry_at + 2)?
        .expect("sign-out cleared cooldown");
    let next = json!({"account":{"type":"chatgpt","email":"next@example.test","planType":"pro"}});
    assert!(immediate.finish(&next, &[], retry_at + 2)?);
    assert_eq!(
        accounts.read_checked_at("lab", "codex")?,
        Some(retry_at + 2)
    );
    Ok(())
}

#[test]
fn continuity_replacement_notes_respect_stateless_and_context_headroom() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store(temp.path().to_owned());

    // Stateless vs stateful replacement note.
    for stateless in [false, true] {
        let turn = json!({
            "id":format!("stateless-{stateless}"), "bot":"ops", "session_fence":1,
            "conversation":{"id":format!("room-{stateless}")},
            "task":{"id":format!("task-{stateless}"),"checkpoint":"saved"},
            "message":{"id":"m1","from_actor":"human:test","body":"continue"},
            "config":{"runtime":"claude","model":"fixture","stateless":stateless}
        });
        let mut settings = turn["config"].clone();
        let plan = Plan::open(&store, &turn, &mut settings, false)?;
        assert_eq!(plan.session(false)["why"], "not_found");
        let prompt = plan.prompt(&turn);
        assert!(prompt.contains("New session."), "{prompt}");
        if stateless {
            assert!(
                prompt.contains("Read the task chat before acting."),
                "{prompt}"
            );
            assert!(!prompt.contains("memory/"), "{prompt}");
        } else {
            let expected = "Read the task chat and memory/ before acting.";
            assert!(prompt.contains(expected), "{prompt}");
        }
    }

    // Ordinary first session has no New session note.
    let first = json!({
        "id":"fresh-1", "bot":"ops", "conversation":{"id":"fresh-room"},
        "message":{"id":"m1","from_actor":"human:test","body":"hello"},
        "config":{"runtime":"claude","model":"fixture","compact_at":100_000}
    });
    let mut settings = first["config"].clone();
    let mut plan = Plan::open(&store, &first, &mut settings, false)?;
    assert_eq!(plan.session(false)["why"], "none_saved");
    assert!(!plan.prompt(&first).contains("New session."));
    // 40k tokens is well under 60% of 100k -> next resumed turn uses short standing prompt.
    plan.context(40_000, false);
    plan.stage(Some("thread-headroom"), "completed", &Value::Null)?;
    continuity::settle(&store, "fresh-1", true)?;

    let short_marker = "Standing instructions and data are unchanged";
    let mut second = first.clone();
    second["id"] = json!("fresh-2");
    second["message"]["id"] = json!("m2");
    let mut settings = second["config"].clone();
    let mut plan = Plan::open(&store, &second, &mut settings, false)?;
    let short_prompt = plan.prompt(&second);
    assert!(short_prompt.contains(short_marker), "{short_prompt}");
    // 60k tokens is at 60% of 100k -> next resumed turn repeats full standing prompt.
    plan.context(60_000, false);
    plan.stage(Some("thread-headroom"), "completed", &Value::Null)?;
    continuity::settle(&store, "fresh-2", true)?;

    let mut third = first;
    third["id"] = json!("fresh-3");
    third["message"]["id"] = json!("m3");
    let mut settings = third["config"].clone();
    let plan = Plan::open(&store, &third, &mut settings, false)?;
    let full_prompt = plan.prompt(&third);
    assert!(!full_prompt.contains(short_marker), "{full_prompt}");
    Ok(())
}
