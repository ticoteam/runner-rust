//! Codex can go on with a goal by itself. Between attempts nobody receives
//! that turn, so the parked reader stops it before the next prompt.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    lifecycle::{Phase, SessionOutput},
    providers::{Adapter, Effect},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    process::Command,
    time::{Instant, sleep, timeout},
};

const THREAD: &str = "thread";

struct Server {
    session: SessionOutput<BufReader<DuplexStream>, DuplexStream>,
    adapter: Adapter,
    out: DuplexStream,
    input: BufReader<DuplexStream>,
}

async fn send(out: &mut DuplexStream, frame: Value) -> Result<()> {
    out.write_all(format!("{frame}\n").as_bytes()).await?;
    Ok(())
}

// Every stream test pauses time. A long wait costs nothing, and a wait for
// silence ends as soon as every task is idle.
async fn next(input: &mut BufReader<DuplexStream>) -> Result<Value> {
    let mut line = String::new();
    timeout(Duration::from_secs(60), input.read_line(&mut line)).await??;
    Ok(serde_json::from_str(&line)?)
}

async fn quiet(input: &mut BufReader<DuplexStream>) {
    let mut line = String::new();
    let read = timeout(Duration::from_secs(1), input.read_line(&mut line)).await;
    assert!(read.is_err(), "unexpected write: {line}");
}

fn pause(id: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"thread/goal/set",
        "params":{"threadId":THREAD,"status":"paused"}})
}

fn stop(id: &Value, turn: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"turn/interrupt",
        "params":{"threadId":THREAD,"turnId":turn}})
}

fn started(thread: &str, turn: &str) -> Value {
    json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}})
}

fn completed(turn: &str, status: &str) -> Value {
    json!({"method":"turn/completed","params":{"threadId":THREAD,
        "turn":{"id":turn,"status":status}}})
}

fn goal(status: &str) -> Value {
    json!({"method":"thread/goal/updated","params":{"threadId":THREAD,
        "goal":{"objective":"Report","status":status}}})
}

fn command(method: &str, thread: &str, turn: &str, id: &str, process: Option<&str>) -> Value {
    json!({"method":method,"params":{"threadId":thread,"turnId":turn,
        "item":{"type":"commandExecution","id":id,"command":"make","processId":process}}})
}

fn request_id(effects: &[Effect]) -> Result<Value> {
    effects
        .iter()
        .rev()
        .find_map(|effect| match effect {
            Effect::Write(frame) if !frame["id"].is_null() => Some(frame["id"].clone()),
            _ => None,
        })
        .context("the adapter made no request")
}

impl Server {
    async fn deliver(&mut self, frame: Value) -> Result<Vec<Effect>> {
        send(&mut self.out, frame).await?;
        let line = self.session.next_line().await?.context("closed output")?;
        Ok(self.adapter.line(&line))
    }

    async fn answer(&mut self, effects: Vec<Effect>, result: Value) -> Result<Vec<Effect>> {
        let id = request_id(&effects)?;
        self.deliver(json!({"id":id,"result":result})).await
    }

    /// Open a thread. The returned request carries the prompt.
    async fn open(prompt: &str, capacity: usize) -> Result<(Self, Vec<Effect>)> {
        let (out, reader) = duplex(16 * 1024);
        let (writer, input) = duplex(capacity);
        let mut server = Self {
            session: SessionOutput::with_input(BufReader::new(reader), "codex", writer),
            adapter: Adapter::new("codex", json!({}))?,
            out,
            input: BufReader::new(input),
        };
        let effects = server.adapter.begin(prompt);
        let effects = server.answer(effects, json!({})).await?;
        let effects = server
            .answer(effects, json!({"thread":{"id":THREAD}}))
            .await?;
        Ok((server, effects))
    }

    async fn begun(&mut self, effects: Vec<Effect>, turn: &str) -> Result<()> {
        self.answer(effects, json!({"turn":{"id":turn}})).await?;
        self.deliver(started(THREAD, turn)).await?;
        assert_eq!(self.adapter.turn_id(), Some(turn));
        Ok(())
    }

    /// Turn `a` is running after the frames given.
    async fn running(frames: Vec<Value>) -> Result<Self> {
        let (mut server, effects) = Self::open("Draft", 4096).await?;
        server.begun(effects, "a").await?;
        for frame in frames {
            server.deliver(frame).await?;
        }
        Ok(server)
    }

    async fn finish(&mut self, turn: &str) -> Result<()> {
        self.deliver(completed(turn, "completed")).await?;
        assert_eq!(self.adapter.phase(), Phase::Ended);
        Ok(())
    }

    fn park(&mut self) {
        self.session.park_with_adapter(&mut self.adapter);
    }

    async fn settle(&mut self) -> bool {
        self.session.settle_codex(&mut self.adapter).await
    }

    /// Turn `a` has ended and the process is parked.
    async fn parked(frames: Vec<Value>) -> Result<Self> {
        let mut server = Self::running(frames).await?;
        server.finish("a").await?;
        server.park();
        Ok(server)
    }

    async fn idle(&self) -> Result<()> {
        timeout(Duration::from_secs(5), async {
            while self.session.busy() {
                sleep(Duration::from_millis(1)).await;
            }
        })
        .await?;
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn a_goal_turn_buffered_before_parking_is_paused_then_interrupted_once() -> Result<()> {
    // The goal's state can come from Codex or from the answer to a control.
    for announced in [true, false] {
        let mut server = if announced {
            Server::running(vec![goal("active")]).await?
        } else {
            let (mut server, effects) = Server::open("/goal Report", 4096).await?;
            let result = json!({"goal":{"objective":"Report","status":"active"}});
            let effects = server.answer(effects, result).await?;
            server.begun(effects, "a").await?;
            server
        };
        server.finish("a").await?;
        // No attempt reads this frame before the process is parked.
        send(&mut server.out, started(THREAD, "b")).await?;
        server.park();
        let first = next(&mut server.input).await?;
        assert_eq!(first, pause(&first["id"]));
        quiet(&mut server.input).await;
        send(
            &mut server.out,
            json!({"id":first["id"],"result":{"goal":{"status":"paused"}}}),
        )
        .await?;
        let second = next(&mut server.input).await?;
        assert_eq!(second, stop(&second["id"], "b"));
        assert_ne!(first["id"], second["id"]);
        // Neither a repeated start nor a turn of the paused goal is stopped.
        for turn in ["b", "c"] {
            send(&mut server.out, started(THREAD, turn)).await?;
        }
        quiet(&mut server.input).await;
        assert!(server.session.open());
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_goal_turn_started_while_kept_is_interrupted_even_when_its_pause_fails() -> Result<()> {
    for refused in [true, false] {
        let mut server = Server::parked(vec![goal("active")]).await?;
        quiet(&mut server.input).await;
        send(&mut server.out, started(THREAD, "b")).await?;
        let first = next(&mut server.input).await?;
        assert_eq!(first, pause(&first["id"]));
        let asked = Instant::now();
        if refused {
            send(
                &mut server.out,
                json!({"id":first["id"],"error":{"message":"busy"}}),
            )
            .await?;
        }
        let second = next(&mut server.input).await?;
        assert_eq!(second, stop(&second["id"], "b"));
        if refused {
            assert!(asked.elapsed() < Duration::from_secs(1));
        } else {
            assert!(asked.elapsed() >= Duration::from_secs(5));
            assert!(asked.elapsed() < Duration::from_secs(6));
        }
        // The goal is still active, so its next turn is stopped too.
        send(&mut server.out, started(THREAD, "c")).await?;
        let third = next(&mut server.input).await?;
        assert_eq!(third, pause(&third["id"]));
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn ended_child_and_goalless_turns_are_left_alone_while_kept() -> Result<()> {
    let child = json!({"method":"thread/started","params":{
        "thread":{"id":"child","parentThreadId":THREAD}}});
    let cleared = json!({"method":"thread/goal/cleared","params":{"threadId":THREAD}});
    for (frames, start) in [
        (vec![], started(THREAD, "b")),
        (vec![goal("active"), goal("paused")], started(THREAD, "b")),
        (vec![goal("active"), goal("complete")], started(THREAD, "b")),
        (vec![goal("active"), cleared], started(THREAD, "b")),
        (vec![goal("active")], started(THREAD, "a")),
        (vec![goal("active"), child], started("child", "b")),
        (vec![goal("active")], started("other", "b")),
        (vec![goal("active")], started(THREAD, " ")),
    ] {
        let mut server = Server::parked(frames).await?;
        send(&mut server.out, start).await?;
        quiet(&mut server.input).await;
        assert!(server.settle().await);
        assert!(server.session.open());
        assert!(!server.adapter.active());
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn takeover_waits_for_the_goal_pause_and_the_stopped_turn_cannot_end_the_next() -> Result<()>
{
    let mut server = Server::parked(vec![goal("active")]).await?;
    send(&mut server.out, started(THREAD, "b")).await?;
    let first = next(&mut server.input).await?;
    assert_eq!(first, pause(&first["id"]));
    {
        let wait = server.session.settle_codex(&mut server.adapter);
        tokio::pin!(wait);
        assert!(timeout(Duration::from_secs(4), &mut wait).await.is_err());
        // The pause's own notification must not reach the next attempt.
        send(&mut server.out, goal("paused")).await?;
        send(
            &mut server.out,
            json!({"id":first["id"],"result":{"goal":{"status":"paused"}}}),
        )
        .await?;
        assert!(wait.await);
    }
    assert!(server.session.open());

    let effects = server.adapter.begin("Continue");
    let prompt = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Write(frame) => Some(frame.clone()),
            _ => None,
        })
        .context("no prompt")?;
    assert_eq!(prompt["method"], "turn/start");
    send(server.session.input().context("no input")?, prompt.clone()).await?;
    let second = next(&mut server.input).await?;
    assert_eq!(second, stop(&second["id"], "b"));
    assert_eq!(next(&mut server.input).await?, prompt);

    // Late frames of the stopped turn, before and after the new turn's id.
    let late = json!({"id":second["id"],"result":{}});
    assert!(server.deliver(late).await?.is_empty());
    let end = completed("b", "interrupted");
    assert!(server.deliver(end.clone()).await?.is_empty());
    assert_eq!(server.adapter.turn_id(), None);
    server.begun(effects, "c").await?;
    assert!(server.deliver(end).await?.is_empty());
    assert!(server.adapter.active());
    server.finish("c").await
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_pause_bounds_takeover_and_a_broken_pipe_refuses_it() -> Result<()> {
    // The goal turn is still unread when the next attempt takes the process.
    let mut server = Server::parked(vec![goal("active")]).await?;
    send(&mut server.out, started(THREAD, "b")).await?;
    let begun = Instant::now();
    assert!(server.settle().await);
    assert!(begun.elapsed() >= Duration::from_secs(5));
    assert!(begun.elapsed() < Duration::from_secs(6));
    let first = next(&mut server.input).await?;
    assert_eq!(first, pause(&first["id"]));
    let second = next(&mut server.input).await?;
    assert_eq!(second, stop(&second["id"], "b"));

    // The process exits while its goal is being paused.
    let mut server = Server::parked(vec![goal("active")]).await?;
    send(&mut server.out, started(THREAD, "b")).await?;
    next(&mut server.input).await?;
    let (out, _) = duplex(1);
    drop(std::mem::replace(&mut server.out, out));
    assert!(!server.settle().await);
    assert!(!server.session.open());

    // A request cut off partway must never be followed by a prompt.
    let (mut server, effects) = Server::open("Draft", 1).await?;
    server.begun(effects, "a").await?;
    server.deliver(goal("active")).await?;
    server.finish("a").await?;
    server.park();
    send(&mut server.out, started(THREAD, "b")).await?;
    let byte = timeout(Duration::from_secs(1), server.input.read_u8()).await??;
    assert_eq!(byte, b'{');
    assert!(!server.settle().await);
    assert!(!server.session.open());
    assert!(server.session.input().is_none());
    Ok(())
}

fn listing(id: &Value, thread: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"thread/backgroundTerminals/list",
        "params":{"threadId":thread}})
}

#[tokio::test(start_paused = true)]
async fn only_commands_with_a_live_terminal_hold_the_kept_process() -> Result<()> {
    let start = |id: &str, process| command("item/started", THREAD, "a", id, process);
    let mut server = Server::parked(vec![
        start("gone", Some("10")),
        start("live", Some("11")),
        start("unnamed", None),
    ])
    .await?;
    assert!(server.session.busy());
    let first = next(&mut server.input).await?;
    assert_eq!(first, listing(&first["id"], THREAD));
    send(
        &mut server.out,
        json!({"id":first["id"],"result":{"data":[],"nextCursor":"more"}}),
    )
    .await?;
    let second = next(&mut server.input).await?;
    let mut expected = listing(&second["id"], THREAD);
    expected["params"]["cursor"] = json!("more");
    assert_eq!(second, expected);
    // A repeated cursor ends the list.
    send(
        &mut server.out,
        json!({"id":second["id"],"result":{"data":[{"processId":"11"}],"nextCursor":"more"}}),
    )
    .await?;
    quiet(&mut server.input).await;
    assert!(server.session.busy());
    // Nothing but the live command was left to hold the process.
    let done = command("item/completed", THREAD, "a", "live", Some("11"));
    send(&mut server.out, done).await?;
    server.idle().await?;

    // An unclaimed terminal could belong to the command without a process.
    let mut server = Server::parked(vec![start("unnamed", None)]).await?;
    let ask = next(&mut server.input).await?;
    send(
        &mut server.out,
        json!({"id":ask["id"],"result":{"data":[{"processId":"12"}]}}),
    )
    .await?;
    quiet(&mut server.input).await;
    assert!(server.session.busy());

    // The next attempt does not wait. Its own park checks the command again.
    assert!(server.settle().await);
    let effects = server.adapter.begin("Continue");
    server.begun(effects, "b").await?;
    server.finish("b").await?;
    server.park();
    let ask = next(&mut server.input).await?;
    assert_eq!(ask, listing(&ask["id"], THREAD));
    send(
        &mut server.out,
        json!({"id":ask["id"],"result":{"data":[]}}),
    )
    .await?;
    server.idle().await
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_late_terminal_list_keeps_its_commands_running() -> Result<()> {
    for failure in [
        Some(json!({"error":{"message":"Method not found"}})),
        Some(json!({"result":{}})),
        None,
    ] {
        let frame = command("item/started", THREAD, "a", "x", Some("10"));
        let mut server = Server::parked(vec![frame]).await?;
        let ask = next(&mut server.input).await?;
        if let Some(mut frame) = failure {
            frame["id"] = ask["id"].clone();
            send(&mut server.out, frame).await?;
        } else {
            sleep(Duration::from_secs(11)).await;
            let late = json!({"id":ask["id"],"result":{"data":[]}});
            send(&mut server.out, late).await?;
        }
        quiet(&mut server.input).await;
        assert!(server.session.busy());
        assert!(server.session.open());
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn commands_of_failed_and_parked_turns_are_checked_after_those_turns_end() -> Result<()> {
    // An error ends turn a without completing its command. The retry is b.
    let mut server =
        Server::running(vec![command("item/started", THREAD, "a", "x", Some("10"))]).await?;
    server
        .deliver(
            json!({"method":"error","params":{"threadId":THREAD,"turnId":"a",
            "willRetry":false,"error":{"message":"synthetic"}}}),
        )
        .await?;
    assert_eq!(server.adapter.phase(), Phase::Ended);
    let effects = server.adapter.begin("Retry");
    server.begun(effects, "b").await?;
    server.finish("b").await?;
    server.park();
    let ask = next(&mut server.input).await?;
    assert_eq!(ask, listing(&ask["id"], THREAD));
    send(
        &mut server.out,
        json!({"id":ask["id"],"result":{"data":[]}}),
    )
    .await?;
    server.idle().await?;

    // A turn nobody owns gets the same check when it ends.
    send(&mut server.out, started(THREAD, "c")).await?;
    let frame = command("item/started", THREAD, "c", "y", Some("11"));
    send(&mut server.out, frame).await?;
    quiet(&mut server.input).await;
    assert!(server.session.busy());
    send(&mut server.out, completed("c", "completed")).await?;
    let ask = next(&mut server.input).await?;
    send(
        &mut server.out,
        json!({"id":ask["id"],"result":{"data":[]}}),
    )
    .await?;
    server.idle().await
}

#[tokio::test(start_paused = true)]
async fn an_earlier_subagent_command_holds_the_process_past_an_interrupted_turn() -> Result<()> {
    let mut server = Server::parked(vec![
        json!({"method":"thread/started","params":{
            "thread":{"id":"child","parentThreadId":THREAD}}}),
        command("item/started", "child", "work", "x", Some("10")),
    ])
    .await?;
    // The subagent's own turn is still running, so its command is not checked.
    quiet(&mut server.input).await;
    assert!(server.session.busy());
    assert!(server.settle().await);

    let effects = server.adapter.begin("Continue");
    server.begun(effects, "b").await?;
    server.adapter.interrupt();
    assert_eq!(server.adapter.phase(), Phase::Interrupted);
    server.deliver(completed("b", "interrupted")).await?;
    assert_eq!(server.adapter.phase(), Phase::Ended);
    assert!(server.adapter.codex_parkable());
    server.park();
    quiet(&mut server.input).await;
    assert!(server.session.busy());
    let done = command("item/completed", "child", "work", "x", Some("10"));
    send(&mut server.out, done).await?;
    server.idle().await
}

#[tokio::test(start_paused = true)]
async fn manual_compact_prevents_reuse_even_after_another_turn() -> Result<()> {
    let (mut server, effects) = Server::open("/compact", 4096).await?;
    server.answer(effects, json!({})).await?;
    assert_eq!(server.adapter.phase(), Phase::Ended);
    assert!(!server.adapter.codex_parkable());

    // A follow-up can run on this attempt before it hands back the child.
    let effects = server.adapter.begin("Continue");
    server.begun(effects, "a").await?;
    server.finish("a").await?;
    assert!(!server.adapter.codex_parkable());
    let mut pi = Adapter::new("pi", json!({}))?;
    pi.begin("/compact");
    assert!(pi.codex_parkable());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn stalled_processes_are_refused_until_an_ordinary_turn_ends() -> Result<()> {
    let mut server = Server::running(vec![]).await?;
    assert_eq!(server.adapter.phase(), Phase::Running);
    server
        .deliver(
            json!({"method":"error","params":{"threadId":THREAD,"turnId":"a",
            "willRetry":true,"error":{"message":"Reconnecting"}}}),
        )
        .await?;
    assert!(!server.adapter.codex_parkable());
    server.finish("a").await?;
    assert!(server.adapter.codex_parkable());
    Ok(())
}

struct Hub {
    case: &'static str,
    bodies: [&'static str; 2],
    issued: usize,
    completed: Vec<Value>,
}

async fn reply(
    State(shared): State<Arc<Mutex<Hub>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = shared.lock().unwrap();
    let parts: Vec<_> = route.split('/').collect();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => {
            let eligible = hub.issued == hub.completed.len()
                && body["busy_lanes"].as_array().is_none_or(Vec::is_empty);
            let attempt = if eligible && hub.issued < 2 {
                let id = ["first", "second"][hub.issued];
                let text = hub.bodies[hub.issued];
                hub.issued += 1;
                json!({"id":id,"lane":"main","bot":"demo","lease_seconds":60,
                    "config":{"runtime":"codex","model":"synthetic",
                        "synthetic_case":hub.case},
                    "conversation":{"id":"room"},
                    "message":{"id":id,"from_actor":"human:test","body":text}})
            } else {
                Value::Null
            };
            json!({"attempt":attempt})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => json!({"started":true}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "events"] => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        ["attempts", _, "complete"] => {
            hub.completed.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

async fn managed(case: &'static str, bodies: [&'static str; 2]) -> Result<Vec<Value>> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let shared = Arc::new(Mutex::new(Hub {
        case,
        bodies,
        issued: 0,
        completed: Vec::new(),
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(reply))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_session":true,"run_timings":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(30),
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
    assert!(result??.status.success());
    Ok(std::mem::take(&mut shared.lock().unwrap().completed))
}

#[tokio::test]
async fn managed_attempt_reuses_the_process_after_its_parked_goal_turn_is_stopped() -> Result<()> {
    // The fixture exits if a prompt arrives before the pause and interrupt.
    let rows = managed("goal-park", ["Draft the report", "Continue the report"]).await?;
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row["outcome"], "completed");
        assert_eq!(row["text"], "Synthetic reply");
    }
    assert_eq!(rows[1]["timings"]["warm"], true);
    Ok(())
}

#[tokio::test]
async fn managed_compact_command_is_followed_by_a_fresh_process() -> Result<()> {
    let rows = managed("ok", ["/compact", "Continue the report"]).await?;
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row["outcome"], "completed");
    }
    assert_ne!(rows[1]["timings"]["warm"], true);
    Ok(())
}
