//! Standing guidance may be left out only while the bot's instruction file is
//! proved unchanged. Every checkout, hub and provider here is synthetic.
#![cfg(unix)]

use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    continuity::{Plan, settle},
    jobs::Jobs,
    services::PromptState,
    state::{self, Config, Store},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const HELD: &str = "Standing instructions and data are unchanged";
const GUIDANCE: &str = "Act as guide";

struct Lab {
    _temp: tempfile::TempDir,
    store: Store,
    bot: PathBuf,
}

impl Lab {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().canonicalize()?);
        let bot = store.0.join("jobs/workspace/repos/team__guide");
        fs::create_dir_all(&bot)?;
        Ok(Self {
            _temp: temp,
            store,
            bot,
        })
    }

    fn claim(&self, id: &str) -> Value {
        json!({
            "id":id,"bot":"guide","conversation":{"id":"room","kind":"task"},
            "config":{"runtime":"claude","model":"synthetic","session":"task"},
            "message":{"id":id,"body":"Review","from_actor":"human:sample"},
            "task":{"id":"demo","title":"Example"}
        })
    }

    /// One accepted turn of the same resumed session. True means shortened.
    fn turn(&self, n: usize) -> Result<bool> {
        let id = format!("turn-{n}");
        let mut a = self.claim(&id);
        PromptState::checkout_instructions(&self.store.0, Some(&self.bot), &mut a);
        let mut plan = Plan::open(&self.store, &a, &mut a["config"].clone(), false)?;
        let text = plan.prompt(&a);
        plan.context(300, false);
        plan.stage(Some("confirmed"), "completed", &Value::Null)?;
        settle(&self.store, &id, true)?;
        let short = text.contains(HELD);
        assert_eq!(text.contains(GUIDANCE), !short, "turn {n}: {text}");
        // The task shows that the session itself is still held.
        assert_eq!(text.contains("demo remains unchanged"), n > 0, "turn {n}");
        Ok(short)
    }
}

#[test]
fn failed_instruction_reads_send_full_guidance_until_a_read_succeeds() -> Result<()> {
    // Each case is a different way for the read to fail.
    for case in ["missing", "directory", "dangling"] {
        let lab = Lab::new()?;
        let file = lab.bot.join("AGENTS.md");
        fs::write(&file, "Synthetic rules")?;
        for n in 0..6 {
            if n == 2 {
                fs::remove_file(&file)?;
                match case {
                    "directory" => fs::create_dir(&file)?,
                    "dangling" => symlink("absent.md", &file)?,
                    _ => {}
                }
            }
            if n == 4 {
                match case {
                    "directory" => fs::remove_dir(&file)?,
                    "dangling" => fs::remove_file(&file)?,
                    _ => {}
                }
                // The original bytes return. The failed reads in between
                // still mean that the earlier digest proves nothing.
                fs::write(&file, "Synthetic rules")?;
            }
            assert_eq!(lab.turn(n)?, matches!(n, 1 | 5), "{case} turn {n}");
        }
    }
    Ok(())
}

#[test]
fn linked_instructions_send_full_guidance_before_and_after_the_target_changes() -> Result<()> {
    for name in ["AGENTS.md", "AGENT.md"] {
        let lab = Lab::new()?;
        let target = lab.bot.join("rules.md");
        fs::write(&target, "Original rules")?;
        symlink("rules.md", lab.bot.join(name))?;
        for n in 0..3 {
            if n == 2 {
                fs::write(&target, "Updated rules")?;
            }
            assert!(!lab.turn(n)?, "{name} turn {n}");
        }
        // A regular file with the same text can be proved unchanged.
        fs::remove_file(lab.bot.join(name))?;
        fs::rename(&target, lab.bot.join(name))?;
        assert!(!lab.turn(3)?);
        assert!(lab.turn(4)?);
    }
    Ok(())
}

#[test]
fn an_external_link_is_neither_read_nor_treated_as_unchanged() -> Result<()> {
    let lab = Lab::new()?;
    let outside = tempfile::tempdir()?;
    let target = outside.path().join("rules.md");
    fs::write(&target, "Outside text")?;
    symlink(&target, lab.bot.join("AGENTS.md"))?;
    // A readable older name must not hide the unusable current one.
    fs::write(lab.bot.join("AGENT.md"), "Older rules")?;
    for n in 0..2 {
        let mut a = lab.claim("probe");
        PromptState::checkout_instructions(&lab.store.0, Some(&lab.bot), &mut a);
        assert_eq!(a["_checkout_instruction"], Value::Null);
        assert!(!lab.turn(n)?);
    }
    assert_eq!(fs::read_to_string(target)?, "Outside text");
    Ok(())
}

#[test]
fn personal_turns_shorten_only_from_the_copy_their_provider_reads() -> Result<()> {
    let lab = Lab::new()?;
    fs::write(lab.bot.join("AGENTS.md"), "Shared checkout")?;
    let copy = |turn: &str, text: &str| -> Result<PathBuf> {
        let path = lab.store.0.join("turn-spaces").join(turn).join("workspace");
        fs::create_dir_all(&path)?;
        fs::write(path.join("AGENTS.md"), text)?;
        Ok(path)
    };
    let mut state = PromptState::default();
    let mut short = |path: &PathBuf, lane: &str| {
        let mut a = lab.claim("personal");
        a["personal"] = json!(true);
        a["lane"] = json!(lane);
        PromptState::checkout_instructions(&lab.store.0, Some(path), &mut a);
        state.render(&a).contains(HELD)
    };
    // Each turn has a new copy. Its text decides, never its path.
    assert!(!short(&copy("turn-a", "One")?, "main"));
    assert!(short(&copy("turn-b", "One")?, "main"));
    assert!(!short(&copy("turn-c", "Two")?, "main"));
    let latest = copy("turn-d", "Two")?;
    assert!(short(&latest, "main"));
    // The shared checkout can differ from the copy, so it proves nothing.
    for _ in 0..2 {
        assert!(!short(&lab.bot, "main"));
    }
    assert!(!short(&latest, "main"));
    assert!(short(&latest, "main"));
    // Relationship work runs in a scratch folder without instructions.
    for _ in 0..2 {
        assert!(!short(&latest, "entity:sample"));
    }
    Ok(())
}

#[derive(Default)]
struct Trace {
    claim: Option<Value>,
    seq: usize,
    thread: Value,
    complete: Value,
}

type Hub = Arc<Mutex<Trace>>;

async fn request(
    State(hub): State<Hub>,
    Path(path): Path<String>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    let body = body.map_or(Value::Null, |Json(value)| value);
    let operation = path.splitn(3, '/').nth(2).unwrap_or_default();
    Json(match (path.as_str(), operation) {
        ("runners/desired", _) => json!({"features":{"run_session":true,"run_notes":true}}),
        ("runners/heartbeat", _) => json!({"turns_at_once":1}),
        ("jobs/claim", _) => json!({"attempt":hub.claim.take()}),
        (_, "start-place") => json!({"reserved":true}),
        (_, "started") => {
            hub.thread = body["thread_id"].clone();
            json!({"started":true})
        }
        (_, "renew") => json!({"lease_seconds":60}),
        (_, "inputs") => json!({"messages":[]}),
        (_, "events") => {
            hub.seq += body["events"].as_array().unwrap().len();
            json!({"ack_seq":hub.seq})
        }
        (_, "complete") => {
            hub.complete = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

struct Managed {
    root: tempfile::TempDir,
    checkout: PathBuf,
    tree: Value,
    hub: Hub,
    server: tokio::task::JoinHandle<()>,
    thread: Value,
    revision: usize,
}

impl Drop for Managed {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Managed {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let config = root.path().join("runner.json");
        state::write(&config, &json!({"synthetic":true,"capacity":1,"url":url}))?;
        let store = Config::open(&config)?.store()?;
        // A linked task checkout is used as it is. A base checkout would have
        // its instruction file migrated and committed before the turn.
        let tree = json!({"repo":"acme/demo","link_id":"link","task_id":"issue",
            "branch":"feature","path":"tasks/issue"});
        let jobs = Jobs::new(&store.0)?;
        let seed = json!({"repo":"acme/demo","files":{"file":"original"}});
        jobs.worktree("seed", &seed).await?;
        jobs.worktree("sync", &tree).await?;
        jobs.worktree("add", &tree).await?;
        let hub = Hub::default();
        let app = Router::new()
            .route("/api/v2/{*path}", post(request).get(request))
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route("/api/v2/runners/me/events", get(|| async { "" }))
            .with_state(hub.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Ok(Self {
            checkout: store.0.join("jobs/workspace/tasks/issue"),
            root,
            tree,
            hub,
            server,
            thread: Value::Null,
            revision: 0,
        })
    }

    /// The provider fixture picks its checks from the message. "Check
    /// subsequent resume" fails unless the standing line, notes and rules were
    /// all left out. "Confirm restored session" fails unless all three came in
    /// full. New notes and rules on each full turn leave only the instruction
    /// file to decide the standing part.
    async fn turn(&mut self, n: usize, short: bool) -> Result<()> {
        let body = match (n, short) {
            (0, _) => "Seed prior session",
            (_, true) => "Check subsequent resume",
            (_, false) => "Confirm restored session",
        };
        if !short {
            self.revision += 1;
        }
        let revision = self.revision;
        let id = format!("turn-{n}");
        let claim = json!({
            "id":id,"bot":"demo","lane":"main","conversation":{"id":"room"},
            "message":{"id":id,"from_actor":"human:test","body":body},
            "config":{"runtime":"claude","model":"synthetic","repo":"acme/demo",
                "synthetic_case":"claude-missing-session"},
            "worktree":self.tree,
            "_repo_rules":format!("Synthetic checkout policy {revision}"),
            "pipeline_notes":{"pipeline":format!("Synthetic station policy {revision}")},
            "lease_seconds":60
        });
        *self.hub.lock().unwrap() = Trace {
            claim: Some(claim),
            ..Default::default()
        };
        // A new runner for each turn, so the provider must resume from disk.
        let status = timeout(
            Duration::from_secs(30),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(self.root.path())
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .arg("--config")
                .arg(self.root.path().join("runner.json"))
                .args(["run", "--once"])
                .status(),
        )
        .await??;
        ensure!(status.success(), "runner exited unsuccessfully");
        let hub = self.hub.lock().unwrap();
        let done = &hub.complete;
        assert_eq!(done["outcome"], "completed", "turn {n}: {done}");
        let notes = if short { "held" } else { "given" };
        assert_eq!(done["notes"], json!({"pipeline":notes}), "turn {n}");
        let kind = if n == 0 { "new" } else { "resumed" };
        assert_eq!(done["session"]["kind"], kind, "turn {n}");
        if n == 0 {
            self.thread = hub.thread.clone();
        }
        assert_eq!(hub.thread, self.thread, "turn {n}");
        Ok(())
    }
}

#[tokio::test]
async fn a_managed_session_gets_full_guidance_while_its_instructions_are_missing() -> Result<()> {
    let mut run = Managed::new().await?;
    let file = run.checkout.join("AGENTS.md");
    fs::write(&file, "Synthetic rules")?;
    for n in 0..6 {
        if n == 2 {
            fs::remove_file(&file)?;
        }
        if n == 4 {
            fs::write(&file, "Synthetic rules")?;
        }
        run.turn(n, matches!(n, 1 | 5)).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_managed_session_gets_full_guidance_while_its_instructions_are_a_link() -> Result<()> {
    let mut run = Managed::new().await?;
    let file = run.checkout.join("AGENT.md");
    let target = run.checkout.join("rules.md");
    fs::write(&target, "Original rules")?;
    symlink("rules.md", &file)?;
    for n in 0..3 {
        if n == 2 {
            fs::write(&target, "Updated rules")?;
        }
        run.turn(n, false).await?;
    }
    assert_eq!(fs::read_to_string(&file)?, "Updated rules");
    // The same session shortens again once the file can be proved unchanged.
    fs::remove_file(&file)?;
    fs::rename(&target, &file)?;
    run.turn(3, false).await?;
    run.turn(4, true).await?;
    Ok(())
}
