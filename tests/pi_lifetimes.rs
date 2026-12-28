//! When a Pi process ends, who may use it next, and what its turn reports.
//! Every child is the runner's own synthetic Pi and every hub is loopback.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    lifecycle::{Keeper, KeptSession, Phase, SessionOutput},
    providers::{Adapter, Effect},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{Instant, timeout},
};

const RUNNER: &str = env!("CARGO_BIN_EXE_tico-runner");

fn pi() -> Adapter {
    Adapter::new("pi", json!({"model":"fixture"})).unwrap()
}

fn events(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .map(|effect| match effect {
            Effect::Event(event) => event,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

fn writes(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

#[test]
fn an_exit_reports_the_failure_pi_already_gave_before_its_status() {
    let refused = json!({"type":"message_end","message":{"role":"assistant",
        "stopReason":"error","errorMessage":"usage limit reached"}});
    for (report, reason, limit) in [
        (Some(refused), "usage limit reached", true),
        (
            Some(json!({"type":"error","error":{"message":"fixture fault"}})),
            "fixture fault",
            false,
        ),
        (None, "Process exited (exit code 3)", false),
    ] {
        let mut pi = pi();
        pi.begin("first");
        if let Some(frame) = report {
            assert!(pi.receive(frame).is_empty());
        }
        let end = events(pi.exit(3, ""));
        assert_eq!(end.len(), 2, "{end:?}");
        assert_eq!(end[0]["kind"], "turn_failed");
        assert_eq!(end[0]["error"], reason);
        assert_eq!(end[0]["limit"], limit);
        assert_eq!(end[0]["exit_code"], 3);
        assert_eq!(end[0]["process_exit"], true);
        assert_eq!(end[1]["state"], "idle");
        assert!(!pi.active());
        assert!(pi.exit(3, "").is_empty());
    }
}

#[test]
fn an_unanswered_stop_ends_at_exit_and_its_late_answer_reaches_nobody() {
    let mut pi = pi();
    let thread = pi.thread_id().unwrap().to_owned();
    pi.begin("first");
    pi.receive(json!({"type":"error","error":"fixture fault"}));
    let clear = writes(pi.interrupt());
    assert_eq!(clear.len(), 1);
    assert_eq!(clear[0]["type"], "clear_queue");
    // The caller can ask again. Pi still receives one request and no abort.
    assert!(pi.interrupt().is_empty());
    assert!(pi.active());
    let end = events(pi.exit(-1, ""));
    assert_eq!(end.len(), 2, "{end:?}");
    assert_eq!(end[0]["kind"], "turn_completed");
    assert_eq!(end[0]["status"], "interrupted");
    assert_eq!(end[1]["state"], "idle");

    let next = writes(pi.begin("next"));
    assert_eq!(next.len(), 1);
    assert_eq!(next[0]["type"], "prompt");
    assert_eq!(pi.thread_id(), Some(thread.as_str()));
    let late = json!({"type":"response","id":clear[0]["id"],"success":true});
    assert!(pi.receive(late).is_empty());
    assert!(pi.active());
}

/// The keeper owns a real child here, as it does for a managed turn.
struct Running {
    child: Child,
    output: SessionOutput<BufReader<ChildStdout>, ChildStdin>,
    adapter: Adapter,
}

impl KeptSession for Running {
    fn idle_limit(&self) -> Duration {
        self.adapter.idle_limit()
    }
    fn last_attempt(&self) -> &str {
        "fixture"
    }
    fn alive(&mut self) -> bool {
        self.output.open() && matches!(self.child.try_wait(), Ok(None))
    }
    fn busy(&self) -> bool {
        self.output.busy()
    }
    fn park_output(&mut self) {
        self.output.park();
    }
    fn resume_output(&mut self) {
        self.output.resume();
    }
}

impl Running {
    fn spawn(home: &std::path::Path) -> Result<Self> {
        let adapter = pi();
        let mut child = Command::new(RUNNER)
            .args(["__synthetic", "pi", "ok"])
            .args(adapter.args())
            .env_clear()
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().context("stdin")?;
        let stdout = child.stdout.take().context("stdout")?;
        Ok(Self {
            child,
            output: SessionOutput::with_input(BufReader::new(stdout), "pi", stdin),
            adapter,
        })
    }

    async fn turn(&mut self) -> Result<()> {
        let mut effects = self.adapter.begin("hello");
        let mut completed = false;
        loop {
            for effect in effects {
                match effect {
                    Effect::Write(frame) => {
                        let input = self.output.input().context("closed input")?;
                        input.write_all(format!("{frame}\n").as_bytes()).await?;
                    }
                    Effect::Event(e) => {
                        completed |= e["kind"] == "turn_completed" && e["status"] == "completed";
                    }
                    other => anyhow::bail!("unexpected {other:?}"),
                }
            }
            if !self.adapter.active() {
                ensure!(completed, "turn did not complete");
                return Ok(());
            }
            let line = timeout(Duration::from_secs(5), self.output.next_line())
                .await??
                .context("Pi closed its output")?;
            effects = self.adapter.line(&line);
        }
    }
}

// Pipe reads use real time. Only the idle interval itself is simulated.
async fn idle_for(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn an_idle_pi_serves_another_turn_until_its_deadline_then_exits() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut pi = Running::spawn(home.path())?;
    let mut stderr = pi.child.stderr.take().context("stderr")?;
    let pid = pi.child.id();
    assert!(pid.is_some());
    pi.turn().await?;

    let mut pool = Keeper::default();
    assert!(pool.keep("room", pi, Phase::Ended, false).is_ok());
    idle_for(899).await;
    pool.prune();
    let mut pi = pool.resume("room").context("Pi was retired early")?;
    assert_eq!(pi.child.id(), pid);
    pi.turn().await?;

    assert!(pool.keep("room", pi, Phase::Ended, false).is_ok());
    idle_for(900).await;
    pool.prune();
    assert!(pool.is_empty());
    assert!(pool.resume("room").is_none());
    // Only the child holds the other end, so EOF means it is gone.
    let mut rest = Vec::new();
    timeout(Duration::from_secs(5), stderr.read_to_end(&mut rest)).await??;
    assert!(rest.is_empty());
    Ok(())
}

#[derive(Default)]
struct Hub {
    queue: VecDeque<Value>,
    root: std::path::PathBuf,
    steers: bool,
    prompted: bool,
    starts: Vec<Value>,
    results: Vec<Value>,
    children: Vec<Option<usize>>,
    stopped: Option<Instant>,
    waited: Option<Duration>,
}
type Shared = Arc<Mutex<Hub>>;

/// Synthetic children run below the fixture's root. The runner itself runs
/// at the root. Zombies have no readable directory and do not count.
fn children(root: &std::path::Path) -> Option<usize> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let running = std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path().join("cwd")).ok())
        .filter(|cwd| cwd.starts_with(root) && cwd != root)
        .count();
    Some(running)
}

async fn complete(state: &Shared, id: &str, body: Value) -> Value {
    let root = {
        let mut hub = state.lock().unwrap();
        if id == "stopped" {
            hub.waited = hub.stopped.map(|at| at.elapsed());
        }
        hub.root.clone()
    };
    // Only failed or stopped turns must have retired their process by now.
    let parks = body["outcome"] == "completed";
    let until = Instant::now() + Duration::from_secs(2);
    let mut count = children(&root);
    while !parks && count.is_some_and(|n| n > 0) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(10)).await;
        count = children(&root);
    }
    let mut hub = state.lock().unwrap();
    hub.children.push(count);
    hub.results.push(body);
    json!({"accepted":true})
}

async fn route(
    State(state): State<Shared>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let parts: Vec<_> = path.split('/').collect();
    if let ["attempts", id, "complete"] = parts.as_slice() {
        return Json(complete(&state, id, body).await);
    }
    let mut hub = state.lock().unwrap();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => json!({"attempt":hub.queue.pop_front()}),
        ["attempts", _, "started"] => {
            hub.starts.push(body["thread_id"].clone());
            json!({"started":true})
        }
        ["attempts", id, "inputs"] if hub.steers => {
            json!({"messages":[{"id":format!("{id}-more"),"body":"continue"}]})
        }
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", "stopped", "renew"] => {
            // Pi has its prompt once the turn is reported as active.
            if hub.prompted && hub.stopped.is_none() {
                hub.stopped = Some(Instant::now());
            }
            json!({"lease_seconds":3.0,"stop":hub.prompted,"stop_reason":"fixture stop"})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            let rows = body["events"].as_array().unwrap();
            hub.prompted |= rows
                .iter()
                .any(|row| row["kind"] == "status" && row["payload"]["state"] == "active");
            json!({"ack_seq":rows.last().unwrap()["seq"]})
        }
        _ => json!({}),
    })
}

fn attempt(id: &str, lane: &str, case: &str, body: &str) -> Value {
    json!({"id":id,"bot":"ops","lane":lane,"conversation":{"id":"room"},"lease_seconds":60.0,
        "message":{"id":id,"from_actor":"human:fixture","body":body},
        "config":{"runtime":"pi","model":"fixture","synthetic_case":case}})
}

async fn run(hub: Hub) -> Result<Hub> {
    let root = tempfile::tempdir()?;
    let state = Arc::new(Mutex::new(Hub {
        root: root.path().canonicalize()?,
        ..hub
    }));
    let features = json!({"features":{"run_session":true,"run_timings":true}});
    let app = Router::new()
        .route("/api/v2/{*path}", post(route))
        .route(
            "/api/v2/runners/desired",
            get(move || async move { Json(features) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let path = root.path().join("runner.json");
    std::fs::write(
        &path,
        json!({"synthetic":true,"capacity":1,
            "url":format!("http://{}", listener.local_addr()?)})
        .to_string(),
    )?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(30),
        Command::new(RUNNER)
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(&path)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    ensure!(output??.status.success(), "the runner failed");
    let result = std::mem::take(&mut *state.lock().unwrap());
    Ok(result)
}

#[tokio::test]
async fn only_a_completed_pi_is_reused_and_a_cold_one_resumes_the_same_session() -> Result<()> {
    // Without a preceding compaction the first fixture exits on this body.
    for (case, body, outcomes, reason) in [
        (
            "compact-check",
            "must compact first",
            ["failed", "completed"],
            "Process exited (exit code 2)",
        ),
        (
            "pi-ack-reject",
            "hello",
            ["failed", "failed"],
            "pi refused the message: fixture refusal",
        ),
        ("ok", "hello", ["completed", "completed"], "Synthetic reply"),
    ] {
        let kept = case == "ok";
        let hub = run(Hub {
            queue: [
                attempt("first", "main", case, body),
                attempt("second", "main", case, "again"),
            ]
            .into(),
            steers: case == "pi-ack-reject",
            ..Default::default()
        })
        .await?;
        let [first, second] = hub.results.as_slice() else {
            panic!("{case}: {:?}", hub.results);
        };
        assert_eq!(first["outcome"], outcomes[0], "{case}: {first}");
        assert_eq!(first["text"], reason, "{case}");
        assert_eq!(first["timings"]["warm"], false, "{case}: {first}");
        assert_eq!(second["outcome"], outcomes[1], "{case}: {second}");
        assert_eq!(second["timings"]["warm"], kept, "{case}: {second}");
        assert_eq!(second["session"]["kind"], "resumed", "{case}: {second}");
        assert_eq!(hub.starts.len(), 2, "{case}");
        assert!(hub.starts[0].is_string(), "{case}");
        assert_eq!(hub.starts[0], hub.starts[1], "{case}");
        // Warmth describes the child at admission. Retention depends on
        // how this particular turn ended, including a successful cold retry.
        assert_eq!(hub.children.len(), outcomes.len());
        for (index, (count, outcome)) in hub.children.iter().zip(outcomes).enumerate() {
            if cfg!(target_os = "linux") {
                assert_eq!(
                    *count,
                    Some(usize::from(outcome == "completed")),
                    "{case} completion {index}"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_stop_pi_never_answers_still_ends_the_turn_and_frees_its_place() -> Result<()> {
    let mut silent = attempt("stopped", "main", "sleep-without-stdout", "hello");
    silent["lease_seconds"] = json!(3.0);
    let hub = run(Hub {
        queue: [silent, attempt("next", "main", "ok", "hello")].into(),
        ..Default::default()
    })
    .await?;
    let [stopped, next] = hub.results.as_slice() else {
        panic!("{:?}", hub.results);
    };
    assert_eq!(stopped["outcome"], "interrupted", "{stopped}");
    assert_eq!(stopped["text"], "fixture stop");
    // This child never reads, so only the driver's fallback can end the turn.
    assert!(hub.waited.context("no stop was sent")? >= Duration::from_secs(2));
    assert!(hub.children[0].is_none_or(|n| n == 0));
    assert_eq!(next["outcome"], "completed", "{next}");
    assert_eq!(next["timings"]["warm"], false);
    if cfg!(target_os = "linux") {
        assert_eq!(hub.children, [Some(0), Some(1)]);
    }
    Ok(())
}
