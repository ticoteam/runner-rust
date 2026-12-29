//! Compare page requests with the chat, conversation and shared bot threads.
//! Every managed claim gets a new process over the same temporary store.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    continuity::{LostThread, Plan, settle},
    state::Store,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Turn {
    claim: Option<Value>,
    thread: Value,
    opens: Vec<String>,
    events: usize,
    result: Value,
}

async fn hub(
    State(state): State<Arc<Mutex<Turn>>>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut turn = state.lock().unwrap();
    let route: Vec<_> = path.split('/').collect();
    Json(match route.as_slice() {
        ["runners", "heartbeat"] => {
            assert!(
                body["capabilities"]
                    .as_array()
                    .is_some_and(|offers| offers.contains(&json!("make_page")))
            );
            json!({"turns_at_once":1})
        }
        ["jobs", "claim"] => json!({"attempt":turn.claim.take()}),
        ["attempts", _, "started"] => {
            turn.thread = body["thread_id"].clone();
            json!({"started":true})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            for event in body["events"].as_array().unwrap() {
                turn.events += 1;
                assert_eq!(event["seq"], turn.events);
            }
            json!({"ack_seq":turn.events})
        }
        ["attempts", _, "capture"] => {
            for line in body["frames"].as_str().unwrap().lines() {
                let row: Value = serde_json::from_str(line).unwrap();
                let method = row["frame"]["method"].as_str().unwrap_or_default();
                if row["dir"] == "out"
                    && matches!(method, "thread/start" | "thread/resume" | "thread/fork")
                {
                    turn.opens.push(method.to_owned());
                }
            }
            json!({})
        }
        ["attempts", _, "complete"] => {
            turn.result = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

struct Lab {
    root: TempDir,
    state: Arc<Mutex<Turn>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Lab {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let state = Arc::new(Mutex::new(Turn::default()));
        let app = Router::new()
            .route("/api/v2/{*path}", post(hub))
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

    /// Run one claim to completion and return the provider thread it used.
    async fn run(&self, row: Value, resumed: bool) -> Result<String> {
        let id = row["id"].as_str().context("missing id")?.to_owned();
        let page = row["make_page"]["task"].is_object();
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
        ensure!(output.status.success(), "runner failed on {id}");
        let turn = std::mem::take(&mut *self.state.lock().unwrap());
        assert!(turn.claim.is_none(), "{id} was not claimed");
        assert_eq!(turn.result["outcome"], "completed", "{id}");
        assert_eq!(turn.result["text"], "Synthetic reply", "{id}");
        let (method, kind) = if resumed {
            ("thread/resume", "resumed")
        } else {
            ("thread/start", "new")
        };
        assert_eq!(turn.opens, [method], "{id}");
        assert_eq!(turn.result["session"]["kind"], kind, "{id}");
        if page {
            assert_eq!(turn.result["session"]["why"], "fresh", "{id}");
        }
        Ok(turn
            .thread
            .as_str()
            .context("missing provider thread")?
            .to_owned())
    }

    fn saved_threads(&self) -> Result<BTreeSet<String>> {
        saved_threads(&Store(self.root.path().join("runner-state")))
    }
}

fn saved_threads(store: &Store) -> Result<BTreeSet<String>> {
    let db = Connection::open(store.0.join("continuity.sqlite"))?;
    let count: i64 = db.query_row("SELECT count(*) FROM bindings", [], |row| row.get(0))?;
    let mut query = db.prepare("SELECT thread FROM bindings WHERE owner IS NULL")?;
    let threads = query
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<BTreeSet<_>, _>>()?;
    assert_eq!(usize::try_from(count)?, threads.len());
    assert_eq!(count, i64::try_from(threads.len())?);
    Ok(threads)
}

fn set(items: &[&String]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).clone()).collect()
}

fn claim(id: &str, session: &str, conversation: Value) -> Value {
    json!({"id":id,"job_id":format!("job-{id}"),"bot":"assistant","lane":"main",
        "conversation":conversation,
        "message":{"id":id,"body":"reply","from_actor":"human:test"},
        "config":{"runtime":"codex","model":"fixture","session":session,
            "synthetic_case":"ok","capture_stream":"on"}})
}

fn private_chat(id: &str, epoch: i64) -> Value {
    let mut row = claim(
        id,
        "bot",
        json!({"id":"personal","root_id":"personal","audience_class":"private"}),
    );
    row["session_epoch"] = json!(epoch);
    row
}

fn page(mut row: Value) -> Value {
    row["make_page"] = json!({"task":{"id":"t1","title":"Plan"}});
    row
}

fn room_turn(id: &str, session: &str, room: &str, epoch: i64, bot_epoch: Option<i64>) -> Value {
    let mut row = claim(id, session, json!({"id":room}));
    row["session_epoch"] = json!(epoch);
    if let Some(epoch) = bot_epoch {
        row["bot_session_epoch"] = json!(epoch);
    }
    row
}

#[tokio::test]
async fn managed_pages_start_alone_and_leave_the_private_chat_resumable() -> Result<()> {
    let lab = Lab::new().await?;
    let chat = lab.run(private_chat("seed", 0), false).await?;
    let first = lab.run(page(private_chat("page-1", 0)), false).await?;
    // The same page task requested again is still a separate request.
    let second = lab.run(page(private_chat("page-2", 0)), false).await?;
    assert_eq!(set(&[&chat, &first, &second]).len(), 3);
    assert_eq!(lab.saved_threads()?, set(&[&chat]));
    assert_eq!(lab.run(private_chat("return", 0), true).await?, chat);
    Ok(())
}

#[tokio::test]
async fn managed_page_epochs_cannot_apply_or_undo_a_chat_clear() -> Result<()> {
    let lab = Lab::new().await?;
    let chat = lab.run(private_chat("seed", 1), false).await?;
    // One page claim predates the chat's counter and another is ahead of it.
    for (id, epoch) in [("stale-page", 0), ("ahead-page", 2)] {
        let own = lab.run(page(private_chat(id, epoch)), false).await?;
        assert_ne!(own, chat);
        assert_eq!(lab.saved_threads()?, set(&[&chat]));
    }
    assert_eq!(lab.run(private_chat("same", 1), true).await?, chat);
    let cleared = lab.run(private_chat("clear", 2), false).await?;
    assert_ne!(cleared, chat);
    assert_eq!(lab.run(private_chat("after", 2), true).await?, cleared);
    assert_eq!(lab.saved_threads()?, set(&[&cleared]));
    Ok(())
}

#[tokio::test]
async fn managed_bot_and_conversation_threads_follow_their_own_epochs() -> Result<()> {
    let lab = Lab::new().await?;
    let turn = |id, session, room, epoch, bot| room_turn(id, session, room, epoch, Some(bot));
    let shared = lab.run(turn("ana", "bot", "c-ana", 0, 3), false).await?;
    assert_eq!(
        lab.run(turn("ben", "bot", "c-ben", 0, 3), true).await?,
        shared
    );
    let own = lab
        .run(turn("ben-own", "task", "c-ben", 0, 3), false)
        .await?;
    assert_ne!(own, shared);

    // Ana's Clear moves the bot counter. Ben's shared turn sees it first.
    let moved = lab
        .run(turn("bot-clear", "bot", "c-ben", 0, 4), false)
        .await?;
    assert_ne!(moved, shared);
    assert_eq!(
        lab.run(turn("own-kept", "task", "c-ben", 0, 4), true)
            .await?,
        own
    );
    assert_eq!(
        lab.run(turn("ana-next", "bot", "c-ana", 1, 4), true)
            .await?,
        moved
    );

    // Ben's own Clear leaves the shared thread alone.
    let own_next = lab
        .run(turn("own-clear", "task", "c-ben", 1, 4), false)
        .await?;
    assert_ne!(own_next, own);
    assert_eq!(
        lab.run(turn("shared-kept", "bot", "c-ben", 1, 4), true)
            .await?,
        moved
    );
    assert_eq!(lab.saved_threads()?, set(&[&moved, &own_next]));
    Ok(())
}

#[tokio::test]
async fn managed_older_hub_counters_are_compared_per_conversation() -> Result<()> {
    let lab = Lab::new().await?;
    let turn = |id, room, epoch| room_turn(id, "bot", room, epoch, None);
    let shared = lab.run(turn("ana", "c-ana", 1), false).await?;
    // Different counters in alternating conversations are not Clears.
    for (id, room, epoch) in [("ben", "c-ben", 0), ("ana-again", "c-ana", 1)] {
        assert_eq!(lab.run(turn(id, room, epoch), true).await?, shared);
    }
    // A hub that sends neither counter keeps the saved thread.
    let bare = claim("bare", "bot", json!({"id":"c-ben"}));
    assert_eq!(lab.run(bare, true).await?, shared);
    let cleared = lab.run(turn("ben-clear", "c-ben", 1), false).await?;
    assert_ne!(cleared, shared);
    assert_eq!(lab.run(turn("last", "c-ana", 1), true).await?, cleared);
    Ok(())
}

fn open(store: &Store, row: &Value) -> Result<(Plan, Value)> {
    let mut settings = row["config"].clone();
    let plan = Plan::open(store, row, &mut settings, false)?;
    Ok((plan, settings))
}

fn finish(store: &Store, row: &Value, thread: &str) -> Result<()> {
    let (mut plan, _) = open(store, row)?;
    plan.stage(Some(thread), "completed", &Value::Null)?;
    settle(store, row["id"].as_str().context("missing id")?, true)
}

#[test]
fn a_page_cannot_revoke_a_running_chat_or_continue_its_thread() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let (mut running, _) = open(&store, &private_chat("chat", 0))?;
    let mut request = page(private_chat("page", 8));
    request["session_fence"] = json!(5);
    request["fork_thread"] = json!("parent");
    // A task on the claim does not turn the page into that task's session.
    request["task"] = json!({"id":"t1","private":true});
    request["config"]["task_model_fallback"] = json!(true);
    let (mut own, settings) = open(&store, &request)?;
    assert!(!own.keep);
    assert_eq!(own.session(false)["why"], "fresh");
    assert!(settings["thread_id"].is_null() && settings["fork_from"].is_null());
    own.stage(Some("page-thread"), "completed", &Value::Null)?;
    settle(&store, "page", true)?;

    running.stage(Some("chat-thread"), "completed", &Value::Null)?;
    settle(&store, "chat", true)?;
    let (next, settings) = open(&store, &private_chat("next", 0))?;
    assert_eq!(settings["thread_id"], "chat-thread");
    assert_eq!(next.key, running.key);
    settle(&store, "next", false)?;

    let mut exact = page(private_chat("exact", 0));
    exact["continue_thread"] = json!("chat-thread");
    assert!(matches!(open(&store, &exact), Err(e) if e.is::<LostThread>()));
    assert_eq!(saved_threads(&store)?, set(&[&"chat-thread".to_owned()]));
    Ok(())
}

#[test]
fn a_task_ignores_counters_from_other_rooms_and_a_clear_drops_its_side_thread() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let turn = |id: &str, room: &str, epoch: i64, side: bool| {
        // The bot counter differs each time and must never apply to a task.
        let mut row = room_turn(id, "task", room, epoch, Some(epoch + 7));
        row["task"] = json!({"id":"work"});
        row["config"]["task_model_fallback"] = json!(side);
        row
    };
    finish(&store, &turn("main", "one", 2, false), "primary")?;
    finish(&store, &turn("side", "one", 2, true), "alternate")?;
    for (id, side, thread) in [
        ("other", false, "primary"),
        ("other-side", true, "alternate"),
    ] {
        let row = turn(id, "two", 0, side);
        assert_eq!(open(&store, &row)?.1["thread_id"], thread);
        settle(&store, id, false)?;
    }
    for (id, side) in [("clear", false), ("clear-side", true)] {
        let row = turn(id, "two", 1, side);
        assert!(open(&store, &row)?.1["thread_id"].is_null());
        settle(&store, id, false)?;
    }
    Ok(())
}

#[test]
fn an_older_store_keeps_its_counter_until_that_source_moves() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let turn = |id: &str, epoch| room_turn(id, "bot", "room", 0, Some(epoch));
    finish(&store, &turn("first", 4), "saved")?;
    let db = Connection::open(store.0.join("continuity.sqlite"))?;
    let epoch: i64 = db.query_row("SELECT epoch FROM rooms", [], |row| row.get(0))?;
    assert_eq!(epoch, 4);
    // The previous schema had the room counter but no table of sources.
    db.execute_batch("DROP TABLE room_epochs;")?;
    drop(db);
    assert_eq!(open(&store, &turn("same", 4))?.1["thread_id"], "saved");
    settle(&store, "same", false)?;
    assert!(open(&store, &turn("clear", 5))?.1["thread_id"].is_null());
    Ok(())
}
