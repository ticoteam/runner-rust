pub mod afterwatch;
mod authority;
pub(crate) mod background;
mod capacity;
mod capture;
mod commands;
mod failed_tools;
mod fragments;
mod grant;
mod handoff;
mod held;
mod inputs;
pub mod late_reply;
mod leases;
pub mod limits;
mod observations;
mod process;
mod settlement;
#[path = "turn/process/sweep.rs"]
pub mod sweep;
pub(crate) use settlement::{PendingCompletion, SavedResult};
mod voice;
use crate::{
    accounts::{Accounts, Lease, antigravity},
    continuity,
    delivery::{Delivery, LeaseLost, Receipt, Stream, Upload},
    drain::Gate,
    hub::{Hub, Refusal, segment},
    integrations::Integrations,
    lifecycle::{Keeper, KeptSession, Phase},
    placement::{Pressure, Start},
    providers::{Adapter, Effect},
    shared,
    state::{self, Store, flight},
};
use anyhow::{Context, Result, ensure};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::{Notify, watch},
    time::{Instant, sleep, sleep_until},
};

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Control {
    Run,
    Interrupt,
    Stop(String),
    Drain { safe: bool },
    Lost,
}

struct Relaunch<'a> {
    paths: &'a crate::isolation::Launch,
    settings: &'a Value,
    relay: &'a crate::integrations::Lease,
    capture: &'a Option<capture::Capture>,
    attempt: &'a Value,
    placed: &'a Value,
    key: &'a str,
    keep: bool,
    plan: &'a mut continuity::Plan,
}

impl Engine {
    async fn restore_claude(
        &self,
        worker: &mut Worker,
        control: &mut watch::Receiver<Control>,
        retry: &mut Relaunch<'_>,
    ) -> Option<Vec<Effect>> {
        let adapter = worker.adapter.claude_replacement()?;
        let mut next = Worker::launch(
            retry.paths,
            retry.settings,
            retry.relay,
            self.python_pi,
            adapter,
            None,
            retry.attempt["id"]
                .as_str()
                .and_then(|id| self.limits.launch(id)),
        )
        .ok()?;
        next.login_stamp = worker.login_stamp;
        next.attach_capture(retry.capture, retry.settings);
        next.skills = worker.skills.take();
        *worker = next;
        let prompt = retry
            .plan
            .restart_prompt(retry.placed, crate::providers::ResumeFailure::Missing);
        let batch = worker.adapter.claude_restart(&prompt);
        // The new session has no native goal, whatever the old one held.
        let mut batch = tokio::select! {
            biased;
            _ = control.wait_for(|v| *v != Control::Run) => return Some(Vec::new()),
            batch = worker.adapter.sync_goal(&self.hub, retry.attempt, None, batch) => batch,
        };
        worker
            .adapter
            .track_goal(&self.goals, retry.key, &retry.attempt["message"]);
        worker
            .adapter
            .refresh_after_compaction(retry.plan.restore());
        batch.extend(worker.adapter.claude_requeue());
        Some(batch)
    }
}

struct Admission {
    gate: Gate,
    signal: watch::Sender<Control>,
    start: Start,
    resumable: bool,
}

#[derive(Debug)]
struct NotSpawned;

impl std::fmt::Display for NotSpawned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider process was not started")
    }
}

enum OpenOutcome {
    Ready(Vec<Effect>),
    Failed(Vec<Effect>),
}

struct Worker {
    directories: crate::isolation::Directories,
    scope: Option<limits::Scope>,
    login_stamp: Option<crate::accounts::LoginStamp>,
    relay_keys: Vec<String>,
    last_attempt: String,
    capture: Option<capture::Capture>,
    claude: bool,
    child: process::Fixture,
    plan_home: Option<antigravity::Home>,
    _fixture: Option<tempfile::NamedTempFile>,
    output: process::Output,
    stderr: process::Stderr,
    skills: Option<std::path::PathBuf>,
    adapter: Adapter,
}
impl KeptSession for Worker {
    fn stop(self) -> Option<watch::Receiver<bool>> {
        Some(self.stop_kept())
    }
    fn idle_limit(&self) -> Duration {
        self.adapter.idle_limit()
    }
    fn last_attempt(&self) -> &str {
        &self.last_attempt
    }
    fn alive(&mut self) -> bool {
        self.output.open() && matches!(self.child.try_wait(), Ok(None))
    }
    fn busy(&self) -> bool {
        self.output.busy()
    }
    fn park_output(&mut self) {
        self.output.park_with_adapter(&mut self.adapter);
    }
    fn resume_output(&mut self) {
        self.output.resume_with_adapter(&mut self.adapter);
        self.stderr.new_turn();
    }
}

impl Worker {
    fn transcript_missed(
        &self,
        home: &std::path::Path,
    ) -> impl Future<Output = bool> + Send + use<> {
        let check = self.adapter.claude_transcript(home);
        async move {
            match check {
                Some(check) => tokio::task::spawn_blocking(move || check.missed())
                    .await
                    .unwrap_or(true),
                None => false,
            }
        }
    }

    fn launch(
        paths: &crate::isolation::Launch,
        settings: &Value,
        relay: &crate::integrations::Lease,
        python_pi: bool,
        mut adapter: Adapter,
        plan_home: Option<antigravity::Home>,
        scope: Option<limits::Scope>,
    ) -> Result<Self> {
        let root = paths.home.as_path();
        let folder = paths.folder.as_path();
        let runtime = settings["runtime"].as_str().context("runtime missing")?;
        let mut fixture = None;
        let mut cmd = if python_pi && runtime == "pi" {
            ensure!(
                cfg!(target_os = "linux") && folder == root && relay.environment().is_empty(),
                "Python fixture requires a private standalone Linux turn"
            );
            // Only the compiled-in source can be launched. Never search PATH
            // or accept an interpreter, executable or script from a claim.
            let mut script = tempfile::Builder::new()
                .prefix("fixture-pi-")
                .suffix(".py")
                .tempfile_in(root)?;
            std::io::Write::write_all(&mut script, include_bytes!("../tests/fixtures/pi_rpc.py"))?;
            let mut cmd = Command::new("/usr/bin/python3");
            cmd.args(["-I", "-B", "-u"]).arg(script.path());
            fixture = Some(script);
            cmd
        } else {
            let mut executable = std::env::current_exe()?;
            if matches!(runtime, "claude" | "claude-code")
                && settings["synthetic_case"] == "missing-child"
            {
                // A regular executable file can never contain a child path.
                executable.push("missing-child");
            }
            let mut cmd = Command::new(executable);
            cmd.args([
                "__synthetic",
                runtime,
                settings["synthetic_case"].as_str().unwrap_or("ok"),
            ]);
            cmd
        };
        cmd.env_clear().envs(relay.environment());
        adapter.configure_mcp(runtime, relay, root, &mut cmd)?;
        cmd.args(adapter.args());
        paths.configure(&mut cmd);
        if let Some(home) = &plan_home {
            home.configure(&mut cmd)?;
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let directories = crate::isolation::Directories::open(paths)?;
        let mut child = process::Fixture::spawn(&mut cmd).context(NotSpawned)?;
        #[cfg(unix)]
        ensure!(
            directories.current(paths),
            "provider directory changed at spawn"
        );
        let (output, stderr) = process::pipes(&mut child, runtime)?;
        Ok(Self {
            directories,
            scope,
            login_stamp: None,
            relay_keys: ["SYNTHETIC_RELAY_TOKEN", "TICOAI_GATEWAY_KEY"]
                .into_iter()
                .filter_map(|name| relay.environment().get(name).cloned())
                .collect(),
            last_attempt: String::new(),
            capture: None,
            claude: matches!(runtime, "claude" | "claude-code"),
            child,
            plan_home,
            _fixture: fixture,
            output,
            stderr,
            skills: None,
            adapter,
        })
    }

    fn attach_capture(&mut self, capture: &Option<capture::Capture>, settings: &Value) {
        self.capture = capture.clone();
        if let Some(trace) = &self.capture {
            trace.attach(settings["runtime"].as_str().unwrap_or_default());
        }
    }

    fn line(&mut self, store: &Store, id: &str, line: &str) -> Vec<Effect> {
        let cleaned = process::without_relay_keys(line, &self.relay_keys);
        let line = cleaned.as_ref();
        if let Some(trace) = &self.capture {
            trace.received(line);
        }
        if !self.claude {
            return self.adapter.line(line);
        }
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        if frame["type"] == "system" && frame["subtype"] == "init" {
            flight::mark(store, id, "claude_init");
        }
        if frame["type"] == "result"
            && frame["parent_tool_use_id"].is_null()
            && !self.adapter.claude_awaits_echo()
        {
            flight::mark(store, id, "claude_result");
        }
        self.adapter.receive(frame)
    }

    async fn send(&mut self, frame: &Value) -> Result<()> {
        if let Some(trace) = &self.capture {
            trace.sent(frame);
        }
        let input = self.output.input().context("closed child input")?;
        input.write_all(format!("{frame}\n").as_bytes()).await?;
        self.adapter.acp_prompt_sent(frame);
        Ok(())
    }

    // Only the open handshake can run before admission. The batch which
    // establishes the session contains the prompt and stays behind /started.
    async fn open_session(
        &mut self,
        mut batch: Vec<Effect>,
        store: &Store,
        id: &str,
    ) -> Result<OpenOutcome> {
        let mut held = Vec::new();
        while self.adapter.opening() {
            // A resumed ACP conversation can open and then refuse a required
            // selection. Preserve that terminal batch, including its cause.
            if !self.adapter.active() {
                held.extend(batch);
                return Ok(if self.adapter.acp_selection_failed() {
                    OpenOutcome::Ready(held)
                } else {
                    OpenOutcome::Failed(held)
                });
            }
            for effect in batch {
                match effect {
                    Effect::Write(frame) => self.send(&frame).await?,
                    other => held.push(other),
                }
            }
            let line = if let Some(until) = self.adapter.acp_open_deadline() {
                tokio::select! {
                    biased;
                    line=self.output.next_line()=>line?,
                    _=sleep_until(until)=>{
                        batch=self.adapter.acp_open_expired();
                        continue;
                    }
                }
            } else {
                self.output.next_line().await?
            }
            .context("provider closed during session setup")?;
            batch = self.line(store, id, &line);
        }
        ensure!(
            self.adapter
                .thread_id()
                .is_some_and(|t| (1..=200).contains(&t.chars().count())),
            "invalid provider thread"
        );
        held.extend(batch);
        Ok(OpenOutcome::Ready(held))
    }

    // Compact a known session without exposing the maintenance response as
    // the user's reply. Account for any observed usage on the same hop.
    async fn compact(&mut self, store: &Store, id: &str, report: &mut Report) -> Result<()> {
        let opening = Instant::now() + Duration::from_secs(30);
        let batch = self.adapter.begin_compaction();
        let mut effects =
            match tokio::time::timeout_at(opening, self.open_session(batch, store, id)).await?? {
                OpenOutcome::Ready(effects) | OpenOutcome::Failed(effects) => effects,
            };
        loop {
            let deadline = self.adapter.compaction_deadline().unwrap_or(opening);
            for effect in effects {
                match effect {
                    Effect::Write(frame) => {
                        tokio::time::timeout_at(deadline, self.send(&frame)).await??
                    }
                    Effect::Event(e) => match e["kind"].as_str() {
                        Some("tokens") => report.observe(store, id, "tokens", &e),
                        Some("turn_completed") if e["status"] != "interrupted" => return Ok(()),
                        Some("turn_completed" | "turn_failed") => {
                            if e["error"].as_str().is_some_and(|text| {
                                text.to_ascii_lowercase().contains("context too large")
                            }) {
                                anyhow::bail!("context too large");
                            }
                            anyhow::bail!("compaction refused")
                        }
                        _ => (),
                    },
                    Effect::Close | Effect::Terminate => {
                        anyhow::bail!("provider closed during compaction")
                    }
                }
            }
            // timeout_at can still complete an immediately ready read
            // after its deadline. A stream of unrelated frames must not
            // extend the wait.
            ensure!(Instant::now() < deadline, "compaction timed out");
            let line = tokio::time::timeout_at(deadline, self.output.next_line())
                .await??
                .context("provider closed during compaction")?;
            effects = self.line(store, id, &line);
        }
    }

    async fn apply(
        &mut self,
        effects: Vec<Effect>,
        stream: &Stream,
        report: &mut Report,
        store: &Store,
        id: &str,
    ) -> Result<()> {
        // Once work is visible the next process must be able to resume it,
        // even if this process never receives a completion receipt.
        if let Some(pairing) = &mut report.pairing
            && self.adapter.confirmed()
            && let Some(provider) = self.adapter.thread_id()
        {
            pairing.observe(store, id, provider)?;
        }
        let mut tools = Vec::new();
        for effect in fragments::joined(effects) {
            let grouped = fragments::pi_tool(&effect);
            if !tools.is_empty() && (!grouped || tools.len() == fragments::TOOL_ROWS) {
                stream.append_batch(std::mem::take(&mut tools)).await?;
            }
            match effect {
                Effect::Write(frame) => self.send(&frame).await?,
                Effect::Close => {
                    self.output.close_input();
                }
                Effect::Terminate => {
                    let _ = self.child.kill().await;
                }
                Effect::Event(mut event) => {
                    if event["kind"] == "diagnostic" && event["failed_tool"].is_object() {
                        failed_tools::record(store, id, event["failed_tool"].take()).await;
                        continue;
                    }
                    if event["kind"] == "turn_failed" && self.adapter.codex_child_event(&event) {
                        // A subagent's interrupt still goes to the server.
                        // Its failure cannot settle or suspend the parent.
                        continue;
                    }
                    if let Some(note) = self
                        .scope
                        .as_ref()
                        .and_then(|scope| scope.explain(id, &mut event))
                    {
                        stream.append("diagnostic", note).await?;
                    }
                    if event["kind"] == "turn_failed"
                        && event["capacity"] == true
                        && event["limit"] == true
                    {
                        // Only an exhausted busy model before any action can
                        // impose an account hold. Intermediate failures cannot.
                        report.busy = Some(event.clone());
                    } else if let Some(account) = &report.account {
                        account.try_record(&event)?;
                    }
                    if let Some(thread) = &report.logical_thread {
                        event["thread_id"] = json!(thread);
                    }
                    let kind = event
                        .as_object_mut()
                        .and_then(|obj| obj.remove("kind"))
                        .context("invalid event")?;
                    let kind = kind.as_str().context("expected event name")?;
                    report.observe(store, id, kind, &event);
                    match kind {
                        "turn_completed" => {
                            report.provider_ended = true;
                            report.outcome = if event["status"] == "interrupted" {
                                // A provider ending its turn is durable evidence. A
                                // local stop or an expired grace period is not.
                                if !self.adapter.interrupting() {
                                    stream
                                        .append("diagnostic", json!({"interruption_complete":true}))
                                        .await?;
                                }
                                "interrupted"
                            } else {
                                "completed"
                            };
                            continue;
                        }
                        "turn_failed" => {
                            report.outcome = "failed";
                            report.limit = event["limit"] == true;
                            report.failure = event["class"].as_str().map(|kind| {
                                json!({
                                    "kind":kind,"code":event["code"],"retryable":event["retryable"],
                                    "capacity":report.limit && event["capacity"]==true
                                })
                            });
                            report.auth_retry = event["auth_retry"] == true
                                && !event["verify_url"].is_string()
                                && !report.used_tool
                                && !report.spoke;
                            report.resets_at = event["resets_at"].as_str().map(str::to_owned);
                            report.error = event["error"].clone();
                            continue;
                        }
                        "thread_confirmed" => {
                            if self.adapter.confirmed()
                                && let Some(thread) = self.adapter.thread_id()
                                && let Some(first) = report.first_session.take()
                                && let Some(text) = held::confirm(first, store, id, thread)
                            {
                                stream.append("diagnostic", json!({"text":text})).await?;
                            }
                            if let Some(handoff) = &mut report.handoff {
                                handoff.confirm(&self.adapter).await?;
                            }
                            continue;
                        }
                        "queue_cleared" => {
                            inputs::record_cleared(stream, &event).await?;
                            continue;
                        }
                        "rate_limits" => continue,
                        "message" => {
                            report.spoke = true;
                            // Once a complete block arrives its streamed prefix must
                            // never reappear in the completion, even for narration.
                            report.partial.clear();
                            if event["progress"] != true
                                && let Some(text) = event["text"].as_str()
                            {
                                report.text = text.into();
                            }
                        }
                        "delta" if event["delta_kind"] != "thought" => {
                            if event["delta_kind"].is_null() {
                                event["delta_kind"] = json!("text");
                            }
                            report
                                .partial
                                .push_str(event["text"].as_str().unwrap_or_default());
                        }
                        "tool" => {
                            report.used_tool = true;
                            if starts_top_level_tool(&event) {
                                report.text.clear();
                                report.partial.clear();
                            }
                        }
                        "steer_refused" => {
                            report.refused = true;
                            continue;
                        }
                        _ => (),
                    }
                    if grouped {
                        tools.push((kind.to_owned(), event));
                    } else {
                        stream.append(kind, event).await?;
                    }
                }
            }
        }
        if !tools.is_empty() {
            stream.append_batch(tools).await?;
        }
        Ok(())
    }
}

// Nested tools and late background results may arrive after the final answer.
fn starts_top_level_tool(event: &Value) -> bool {
    if event["parent_id"].as_str().is_some_and(|id| !id.is_empty()) {
        return false;
    }
    match event["phase"].as_str() {
        Some(phase) => phase == "tool_execution_start",
        None => matches!(event["status"].as_str(), None | Some("started")),
    }
}

#[derive(Default)]
struct Report {
    logical_thread: Option<String>,
    pairing: Option<continuity::Pairing>,
    first_session: Option<continuity::FirstSession>,
    handoff: Option<handoff::Handoff>,
    meter: crate::meter::Meter,
    provider_ended: bool,
    ended_on_wait: bool,
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    output_seen: bool,
    text_seen: bool,
    account: Option<Lease>,
    outcome: &'static str,
    text: String,
    partial: String,
    error: Value,
    limit: bool,
    resets_at: Option<String>,
    failure: Option<Value>,
    auth_retry: bool,
    used_tool: bool,
    spoke: bool,
    busy: Option<Value>,
    continues: bool,
    yielded: bool,
    drained_goal: Option<String>,
    refused: bool,
    undelivered: Vec<(String, String)>,
    inputs_seen: HashSet<String>,
}
impl Report {
    fn completion(self, features: handoff::Features) -> Value {
        let mut text = if self.text.is_empty() {
            self.partial
        } else {
            self.text
        };
        if let Some(error) = self.error.as_str()
            && (text.is_empty() || self.outcome == "interrupted")
        {
            text = error.into();
        }
        let mut body =
            json!({"outcome":self.outcome,"text":text.chars().take(200_000).collect::<String>()});
        if let Some(n) = self.tokens_in {
            body["tokens_in"] = json!(n);
        }
        if let Some(n) = self.tokens_out {
            body["tokens_out"] = json!(n);
        }
        if self.continues {
            body["continues"] = json!(true);
        }
        if self.yielded {
            body["yielded"] = json!(true);
        }
        if self.limit {
            body["limited"] = json!(true);
            if features.limit_resets_at
                && let Some(reset) = self.resets_at
            {
                body["limit_resets_at"] = json!(reset);
            }
        } else if self.auth_retry && self.outcome == "failed" {
            body["retryable"] = json!(true);
        }
        if features.run_failure
            && self.outcome == "failed"
            && let Some(fields) = self.failure
        {
            body["failure"] = fields;
        }
        if !self.undelivered.is_empty() {
            body["undelivered"] = json!(
                self.undelivered
                    .iter()
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>()
            );
        }
        body
    }
}

#[derive(Clone)]
pub struct Engine {
    pub(crate) shells: Option<background::Shells>,
    pub(crate) codex_exclusions: Value,
    limits: limits::Limits,
    pub diagnostics: crate::perf::Diagnostics,
    pub(crate) usage_features: Arc<Mutex<crate::meter::Features>>,
    run_diagnostics: Arc<std::sync::atomic::AtomicBool>,
    pub notes_enabled: Arc<std::sync::atomic::AtomicBool>,
    pub session_enabled: Arc<std::sync::atomic::AtomicBool>,
    pub snapshot_enabled: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) catalog: crate::catalog::Catalog,
    pub hub: Hub,
    pub store: Store,
    pub accounts: Accounts,
    pub integrations: Integrations,
    pub slots: crate::admission::Slots,
    pub pressure: Arc<Pressure>,
    leases: Arc<leases::Leases>,
    renewal: Option<tokio::task::AbortHandle>,
    threads: Arc<Mutex<handoff::Features>>,
    goals: crate::providers::native_goals::GoalCounts,
    python_pi: bool,
    bot_workspaces: bool,
    synthetic_faults: bool,
    codex_reaper: process::ReaperControl,
    pub(crate) attempt_grants: bool,
    pub(crate) burst_fence: watch::Sender<bool>,
    fast_capacity_fixture: bool,
    checkouts: Arc<crate::jobs::Checkouts>,
    delivery: Delivery,
    keeper: Arc<Mutex<Keeper<Worker>>>,
}
impl Engine {
    pub fn new(config: &state::Config) -> Result<Self> {
        let hub = Hub::new(&config.url)?;
        let store = config.store()?;
        let integrations = Integrations::new(hub.clone(), &store.0)?;
        integrations.set_screen(config.screen);
        let slots = crate::admission::Slots::default();
        slots.set(config.capacity);
        let limits = limits::Limits::open(config)?;
        for line in limits.notices() {
            eprintln!("tico-runner: {line}");
        }
        Ok(Self {
            limits,
            shells: None,
            codex_exclusions: Value::Null,
            diagnostics: Default::default(),
            usage_features: Default::default(),
            run_diagnostics: Default::default(),
            notes_enabled: Default::default(),
            session_enabled: Default::default(),
            snapshot_enabled: Default::default(),
            slots,
            pressure: Arc::default(),
            leases: Arc::new(leases::Leases::new(&config.url)?),
            renewal: None,
            attempt_grants: config.integrations["attempt_grants"] == true,
            burst_fence: watch::Sender::new(false),
            threads: Default::default(),
            goals: Default::default(),
            python_pi: config.integrations["python_pi_fixture"] == true,
            bot_workspaces: config.integrations["bot_workspaces"] == true,
            fast_capacity_fixture: config.integrations["fast_capacity_fixture"] == true,
            synthetic_faults: config.integrations["faults"]["synthetic"] == true,
            codex_reaper: process::ReaperControl::from_setting(&config.integrations["faults"])?,
            catalog: crate::catalog::Catalog::new(config, hub.clone())?,
            checkouts: Arc::default(),
            hub,
            store,
            accounts: Accounts::open(config)?,
            integrations,
            delivery: Delivery::with_retry_ms(config.upload_retry_ms).sample_pi(
                config.integrations["python_pi_fixture"] == true
                    && config.integrations["measure_delivery"] == true,
            ),
            keeper: Arc::new(Mutex::new(Keeper::with_capacity(config.capacity))),
        })
    }
    pub(crate) fn thread_features(&self, flags: &Value) {
        self.limits.negotiate(flags["turn_memory_limit"] == true);
        self.run_diagnostics.store(
            flags["run_diagnostics"] == true,
            std::sync::atomic::Ordering::Relaxed,
        );
        *self.threads.lock().unwrap() = handoff::Features {
            thread: flags["attempt_thread"] == true,
            source: flags["source_continue"] == true,
            capacity: flags["capacity_continue"] == true,
            run_failure: flags["run_failure"] == true,
            run_pushes: flags["run_pushes"] == true,
            limit_resets_at: flags["limit_resets_at"] == true,
        };
    }

    pub(crate) fn pushed(&self, bots: &[Value]) {
        self.checkouts.pushed(&self.store.0, bots);
    }

    pub fn checkout_warning(&self, bot: &str) -> Option<String> {
        self.checkouts.warning(bot)
    }
    fn snapshot(&self, body: Value) -> Value {
        self.diagnostics.with_snapshot(
            body,
            self.snapshot_enabled
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }
    async fn stop_previous(&self, lane: &str, previous: Worker, stream: &Stream) -> Result<bool> {
        let release = Keeper::release(&self.keeper, lane, previous);
        if matches!(
            tokio::time::timeout(Duration::from_secs(6), release).await,
            Ok(Ok(()))
        ) {
            return Ok(true);
        }
        stream
            .append(
                "diagnostic",
                json!({"text":"Previous provider exit unconfirmed. No replacement started."}),
            )
            .await?;
        Ok(false)
    }

    pub(crate) fn has_kept(&self) -> bool {
        let pool = self.keeper.lock().unwrap();
        !pool.is_empty() || pool.outstanding().any(|stop| stop.has_changed().is_ok())
    }
    pub fn reap(&self, end: &[String]) -> usize {
        self.keeper.lock().unwrap().end_kept(end)
    }
    pub(crate) async fn close_kept(&self) -> Result<()> {
        let (mut children, pending) = {
            let mut pool = self.keeper.lock().unwrap();
            (pool.take_all(), pool.outstanding().collect::<Vec<_>>())
        };
        // Send EOF to the whole pool together. A slow exit consumes only
        // the remaining portion of the pool's shared grace period.
        for worker in &mut children {
            worker.output.close_input();
        }
        let until = Instant::now() + Duration::from_secs(2);
        for mut worker in children {
            if let Ok(status) = tokio::time::timeout_at(until, worker.child.wait()).await {
                status?;
            } else {
                worker.child.kill().await?;
            }
        }
        // A closed watch has already ended, including when a wait failed.
        // Do not repeat its turn diagnostic as a failure at shutdown.
        let until = Instant::now() + Duration::from_secs(6);
        for mut stop in pending {
            let _ = tokio::time::timeout_at(until, stop.wait_for(|done| *done))
                .await
                .context("timed out shutting down provider sessions")?;
        }
        Ok(())
    }

    pub(crate) fn prune_kept(&self) {
        self.keeper.lock().unwrap().prune();
    }
    pub(crate) fn working(&self) -> Vec<String> {
        self.keeper.lock().unwrap().working()
    }
    fn publisher(
        &self,
    ) -> impl Fn(Upload) -> std::pin::Pin<Box<dyn Future<Output = Result<Receipt>> + Send>>
    + Send
    + Sync
    + use<> {
        let hub = self.hub.clone();
        let store = self.store.clone();
        move |u| {
            let hub = hub.clone();
            let store = store.clone();
            Box::pin(async move {
                match hub.publish(&u.attempt, &u.events, &u.key).await {
                    Ok(answer) => {
                        if u.events
                            .iter()
                            .any(|row| matches!(row.kind.as_str(), "delta" | "message"))
                        {
                            flight::mark(&store, &u.attempt, "first_delta_posted");
                        }
                        Ok(Receipt::Ack(answer.ack_seq))
                    }
                    Err(e) => match e.downcast_ref::<Refusal>() {
                        Some(r) if r.status == 413 => Ok(Receipt::TooLarge),
                        Some(r) if r.status == 422 && r.detail.contains("planned_drain") => {
                            Ok(Receipt::LegacyDrain)
                        }
                        Some(r) if r.lost() => Ok(Receipt::Lost),
                        Some(r) if r.retry() => Err(e),
                        _ => Ok(Receipt::Refused),
                    },
                }
            })
        }
    }
    pub async fn recover(&self) -> Result<()> {
        self.recover_startup(false).await.map(drop)
    }

    pub(crate) async fn recover_startup(&self, continuous: bool) -> Result<Vec<SavedResult>> {
        let mut deferred = Vec::new();
        crate::isolation::recover(&self.store)?;
        shared::restore(&self.store)?;
        crate::jobs::Jobs::new(&self.store.0)?
            .recover_burst(&self.store)
            .await?;
        continuity::prune(&self.store)?;
        let legacy = crate::delivery::compat::import_fixture(&self.store.0)?;
        self.delivery
            .recover(&self.store.0, self.publisher())
            .await?;
        let mut pending: Vec<_> = legacy.into_iter().map(SavedResult::Imported).collect();
        for entry in std::fs::read_dir(self.store.0.join("pending"))? {
            let path = entry?.path();
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let id = segment(
                path.file_stem()
                    .and_then(|n| n.to_str())
                    .context("bad pending id")?,
            )?;
            pending.push(SavedResult::Native(id.to_owned()));
        }
        for item in pending {
            match self.retry_output(&item).await {
                Err(e) if continuous && e.is::<PendingCompletion>() => deferred.push(item),
                result => result?,
            }
        }
        Ok(deferred)
    }

    // Unlike startup recovery, this path can run alongside active turns.
    // It never restores workspace state or opens a neighboring journal.
    pub(crate) async fn retry_output(&self, item: &SavedResult) -> Result<()> {
        let id = match item {
            SavedResult::Imported(saved) => return self.retry_import(saved).await,
            SavedResult::Native(id) => id.as_str(),
        };
        match self.recover_pending(id, false).await {
            Err(error) if error.is::<LeaseLost>() => {
                self.delivery.retire(&self.store.0, id)?;
                continuity::settle(&self.store, id, false)?;
                shared::finish(&self.store, id)
            }
            result => result,
        }
    }
    async fn recover_pending(&self, id: &str, worker_failed: bool) -> Result<()> {
        if shared::finished(&self.store, id)? {
            return Ok(());
        }
        let path = self.store.pending(id)?;
        let mut body: Value = state::read(&path)?;
        if body.get("error").is_some() && body.get("last_seq").is_none() {
            if worker_failed {
                body["error"] = json!("Turn interrupted by a worker fault");
            }
            let unread = shared::unread(&self.store, id)?;
            if !unread.is_empty() {
                for mid in &unread {
                    shared::input_phase(&self.store, id, mid, "carried")?;
                }
                body["undelivered"] = json!(unread);
            }
        }
        // Dropping the stream requests cancellation. Its final file write
        // can briefly retain the lock. Never open a second writer.
        let until = Instant::now() + Duration::from_secs(2);
        let stream = loop {
            match self.delivery.start(&self.store.0, id, self.publisher()) {
                Ok(stream) => break stream,
                Err(err)
                    if worker_failed
                        && Instant::now() < until
                        && matches!(
                            err.downcast_ref::<std::fs::TryLockError>(),
                            Some(std::fs::TryLockError::WouldBlock)
                        ) =>
                {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(err) => return Err(err),
            }
        };
        body["last_seq"] = json!(stream.finish().await?);
        state::write(&path, &body)?;
        self.deliver_result(id, &body, continuity::Receipt::Replayed)
            .await
            .map(drop)
    }

    pub async fn run(
        &self,
        attempt: Value,
        control: watch::Sender<Control>,
        wake: Arc<Notify>,
        places: bool,
    ) -> Result<()> {
        self.managed(attempt, control, wake, places, Gate::default())
            .await
    }

    pub(crate) async fn managed(
        &self,
        mut attempt: Value,
        control: watch::Sender<Control>,
        wake: Arc<Notify>,
        places: bool,
        gate: Gate,
    ) -> Result<()> {
        grant::sanitize_for_storage(&mut attempt);
        continuity::apply_source(&mut attempt)?;
        let id = segment(attempt["id"].as_str().context("missing attempt id")?)?;
        if shared::finished(&self.store, id)? {
            return Ok(());
        }
        let lease = match &attempt["lease_seconds"] {
            Value::Null => 60.,
            value => value.as_f64().unwrap_or_default(),
        };
        if !self.store.pending(id)?.try_exists()? {
            shared::claim(&self.store, id, &attempt)?;
        }
        flight::mark(&self.store, id, "claimed");
        // A ready local slot can be taken before the renewal task's first
        // poll. Fence an invalid initial lease here, before either can run.
        if lease <= 0. {
            control.send_replace(Control::Lost);
        }
        let mut supervisors = tokio::task::JoinSet::new();
        // The handle belongs to this single attempt. No mutable registry
        // or ID lookup can stop a later occupant of the same lane.
        let mut running = self.clone();
        running.renewal = Some(
            self.leases
                .supervise(&mut supervisors, id, control.clone(), lease),
        );
        let minutes = attempt["config"]["max_run_minutes"]
            .as_f64()
            .filter(|v| *v > 0.)
            .unwrap_or(1440.);
        let deadline =
            Instant::now() + Duration::from_secs_f64((minutes * 60.).min(86400.0 * 365.));
        let authority = authority::Authority::new(control.clone(), deadline);
        supervisors.spawn(authority.timer());
        // Keep the reservation and its renewal alive while recovering the
        // failed worker. The failed future is dropped before reopening its log.
        let work = async {
            let run = running.execute(id, &attempt, &authority, wake, places, gate);
            match std::panic::AssertUnwindSafe(run).catch_unwind().await {
                Ok(outcome) => outcome,
                Err(_) => running.recover_pending(id, true).await,
            }
        };
        let result = tokio::select! {
            biased;
            _=authority.revoked()=>Err(LeaseLost.into()),
            result=work=>result,
        };
        if let Some(shells) = &self.shells {
            shells.settled(id, result.is_ok());
        }
        supervisors.shutdown().await;
        flight::end(
            &self.store,
            id,
            attempt["bot"].as_str().unwrap_or_default(),
            attempt["config"]["runtime"].as_str().unwrap_or_default(),
            if result.is_ok() {
                "interrupted"
            } else {
                "failed"
            },
            result.is_ok(),
        );
        if result.as_ref().err().is_some_and(|e| {
            e.is::<LeaseLost>() || e.downcast_ref::<Refusal>().is_some_and(Refusal::lost)
        }) {
            self.delivery.retire(&self.store.0, id)?;
            continuity::settle(&self.store, id, false)?;
            shared::finish(&self.store, id)?;
            return Ok(());
        }
        result
    }

    async fn start(
        &self,
        id: &str,
        body: &Value,
        admission: &mut Admission,
        control: &mut watch::Receiver<Control>,
    ) -> Result<bool> {
        ensure!(
            body["thread_id"]
                .as_str()
                .is_some_and(|s| (1..=200).contains(&s.chars().count())),
            "invalid start thread"
        );
        let mut body = self.snapshot(body.clone());
        admission.start.decorate(&mut body);
        for pass in 0..5 {
            if pass > 0 {
                admission.start.release();
                tokio::select! {
                    _=control.wait_for(|v|*v!=Control::Run)=>return Ok(false),
                    _=sleep(Duration::from_secs(1 << (pass-1)))=>(),
                }
                if !admission.start.acquire(self, id, control).await? {
                    return Ok(false);
                }
            }
            if *control.borrow() != Control::Run {
                return Ok(false);
            }
            if !admission.gate.begin(admission.resumable) {
                return Ok(false);
            }
            shared::running(&self.store, id)?;
            let key = if pass == 0 {
                format!("started:{id}")
            } else {
                format!("started:{id}:{pass}")
            };
            match self
                .hub
                .post(&format!("attempts/{id}/started"), &body, &key)
                .await
            {
                Ok(_) => {
                    flight::mark(&self.store, id, "acknowledged");
                    return Ok(true);
                }
                Err(e) => match e.downcast_ref::<Refusal>().map(|r| r.code.as_str()) {
                    Some("start_wait") => {
                        if admission.gate.refused() {
                            admission.signal.send_if_modified(|current| {
                                if *current != Control::Run {
                                    return false;
                                }
                                *current = Control::Drain { safe: true };
                                true
                            });
                            return Ok(false);
                        }
                        continue;
                    }
                    Some("payer_wait") => return Err(LeaseLost.into()),
                    Some("burst_draining") => {
                        self.burst_fence.send_replace(true);
                        return Ok(false);
                    }
                    _ => return Err(e),
                },
            }
        }
        Ok(false)
    }

    async fn unstarted(
        &self,
        id: &str,
        control: &watch::Receiver<Control>,
        held: bool,
    ) -> Result<()> {
        // Renewal can publish the loss between the outer select's first
        // poll and the parked placement's wakeup. No claim remains to return.
        if *control.borrow() == Control::Lost {
            return Err(LeaseLost.into());
        }
        if *self.burst_fence.borrow() || matches!(*control.borrow(), Control::Drain { .. }) {
            return self.hand_back(id).await;
        }
        let mut body = self.snapshot(json!({"outcome":"interrupted","text":"","last_seq":0}));
        if held {
            body["primary_held"] = json!(true);
        }
        if let Control::Stop(reason) = &*control.borrow() {
            body["text"] = json!(reason);
        }
        state::write(&self.store.pending(id)?, &body)?;
        self.complete(id, &body).await.map(drop)
    }

    pub(crate) async fn hand_back(&self, id: &str) -> Result<()> {
        if shared::finished(&self.store, id)? {
            return Ok(());
        }
        let pending = self.store.pending(id)?;
        let body = self.snapshot(json!({"outcome":"interrupted","text":"","yielded":true}));
        state::write(&pending, &body)?;
        let stream = self.delivery.start(&self.store.0, id, self.publisher())?;
        stream
            .append(
                "status",
                json!({"yielded":"Returning unstarted claim during drain","planned_drain":true}),
            )
            .await?;
        let mut body = body;
        body["last_seq"] = json!(stream.finish().await?);
        state::write(&pending, &body)?;
        self.complete(id, &body).await.map(drop)
    }

    async fn execute(
        &self,
        id: &str,
        attempt: &Value,
        authority: &authority::Authority,
        wake: Arc<Notify>,
        places: bool,
        gate: Gate,
    ) -> Result<()> {
        let begun = chrono::Utc::now().timestamp();
        let mut control = authority.signal.subscribe();
        let grant = match grant::bind(attempt) {
            Ok(None) => None,
            Ok(Some(value)) if self.attempt_grants => Some(value),
            _ => return self.unstarted(id, &control, false).await,
        };
        let mismatched = crate::providers::mismatched_harness(&attempt["config"]);
        let mut held = if grant.is_none() && !mismatched {
            held::Hold::read(&attempt["config"])
        } else {
            None
        };
        let mut start = Start::new(attempt, places);
        if !start.acquire(self, id, &mut control).await? {
            return self.unstarted(id, &control, held.is_some()).await;
        }
        let mut admission = Admission {
            gate,
            signal: authority.signal.clone(),
            start,
            resumable: false,
        };
        let publisher = self.publisher();
        let refused = authority.refused.clone();
        let signal = authority.signal.clone();
        let stream = self.delivery.start(&self.store.0, id, move |upload| {
            let value = publisher(upload);
            let tx = signal.clone();
            let refused = refused.clone();
            async move {
                let receipt = value.await?;
                if matches!(receipt, Receipt::Lost) {
                    refused.notify_one();
                    tx.send_replace(Control::Lost);
                }
                Ok(receipt)
            }
        })?;
        let mut parked = None;
        let mut source_continuation = None;
        let mut report = Report {
            outcome: "failed",
            error: json!("no available provider"),
            ..Default::default()
        };
        let mut session = json!({"kind":"new","why":"first"});
        let mut notes = None;
        let mut fallback = attempt["source_continuation"].get("harness").cloned();
        let mut primary_limited = false;
        let mut first = true;
        let mut requirement = None;
        let mut primary_refusal: Option<Report> = None;
        let mut prestart_failed = false;
        let mut acknowledged = false;
        let mut had_provider = false;
        let capture = capture::Capture::new(&attempt["config"]);
        let routes = self.accounts.routes(attempt)?;
        let mut providers = routes.providers;
        let mut unavailable = routes.unavailable.filter(|_| {
            grant.is_none()
                && held.is_none()
                && continuity::may_fallback(attempt, true, false, false)
        });
        if grant.is_some() {
            providers.truncate(1);
        }
        let mut skills = crate::services::SkillDelivery::begin(&self.store.0, &self.hub, attempt);
        let mut space = crate::isolation::AttemptSpace::open(
            &self.store,
            attempt,
            self.bot_workspaces && !self.python_pi,
        )?;
        let burst = attempt["burst_repository"].as_str();
        let mut burst_problem = None;
        let mut burst_screen = crate::redaction::Redactor::default();
        let placement = if mismatched {
            // A legacy server may still pair Antigravity with Gemini. Do
            // not activate a login, prepare Git or try a fallback on its behalf.
            let reason = "The harness and runtime differ. Update the server and retry this turn.";
            stream.append("error", json!({"error":reason})).await?;
            report.error = json!(reason);
            providers.clear();
            Ok(None)
        } else if space.scratch() || *control.borrow() != Control::Run {
            Ok(None)
        } else {
            let preparing = control.clone();
            let checkout = async {
                let mut prepared = if let Some(repo) = burst {
                    ensure!(!space.disposable(), "Burst requires a persistent checkout");
                    let mut prepared = std::borrow::Cow::Borrowed(attempt);
                    if attempt["config"]["repo"].is_null() {
                        prepared.to_mut()["config"]["repo"] = json!(repo);
                    }
                    prepared
                } else {
                    self.catalog.prepare(attempt, preparing.clone()).await?
                };
                if space.personal() {
                    prepared.to_mut()["worktree"] = Value::Null;
                }
                let selected = self
                    .checkouts
                    .wait(&self.store.0, &prepared, preparing.clone())
                    .await?;
                let running = *preparing.borrow() == Control::Run;
                if running && let Some(checkout) = &selected {
                    space.prepare_copy(checkout).await?;
                }
                Ok::<_, anyhow::Error>(selected)
            };
            tokio::pin!(checkout);
            match tokio::time::timeout(Duration::from_millis(1500), &mut checkout).await {
                Ok(ready) => ready,
                Err(_) => {
                    // Keep polling Git with its locks in scope, even if the
                    // release is slow or fails. A release failure takes priority.
                    let release =
                        admission
                            .start
                            .defer_preparation(&self.hub, id, &admission.signal);
                    let (deferred, ready) = tokio::join!(release, checkout);
                    deferred?;
                    if ready.is_ok() && !admission.start.acquire(self, id, &mut control).await? {
                        stream.abort().await;
                        return self.unstarted(id, &control, held.is_some()).await;
                    }
                    ready
                }
            }
        };
        if *control.borrow() != Control::Run {
            stream.abort().await;
            return self.unstarted(id, &control, held.is_some()).await;
        }
        let checkout = match placement {
            Ok(placement) => placement,
            Err(error) => {
                if let Some(reason) = crate::jobs::Checkouts::timeout_reason(&error) {
                    stream
                        .append(
                            "diagnostic",
                            json!({"runner_error":reason,"error_type":"CheckoutTimeout"}),
                        )
                        .await?;
                }
                report.error = json!(format!("Checkout preparation failed: {error}"));
                providers.clear();
                None
            }
        };
        if burst.is_some() && checkout.is_none() {
            burst_problem = Some("mismatch");
            report.error = json!("The prepared Burst checkout is no longer available");
            providers.clear();
        }
        // Bind both warm hosts and persisted threads to the selected directory.
        // A fallback changes provider, never the turn's working directory.
        let mut placed = std::borrow::Cow::Borrowed(attempt);
        if let Some(selected) = &checkout {
            placed.to_mut()["worktree"] = selected.binding.clone();
        } else if let Some(binding) = space.binding() {
            placed.to_mut()["worktree"] = binding;
        }
        if space.personal() {
            let binding = json!(["personal", placed["worktree"]]);
            placed.to_mut()["worktree"] = binding;
        }
        crate::services::PromptState::checkout_instructions(
            &self.store.0,
            space.personal_copy().or_else(|| {
                checkout
                    .as_ref()
                    .map(|selected| selected.directory.as_path())
            }),
            placed.to_mut(),
        );
        if let Some(hold) = &mut held {
            hold.choose(attempt, &mut providers);
        }
        // Preserve original indices so a held primary never owns the fallback's binding.
        let mut options = providers
            .into_iter()
            .enumerate()
            .skip(usize::from(held.is_some()))
            .collect::<std::collections::VecDeque<_>>();
        let mut gateway_limited = false;
        let mut expired_before_launch = false;
        while let Some((index, mut settings)) = options.pop_front() {
            if settings["runtime"] == "codex" {
                settings["broken_versions"] = self.codex_exclusions.clone();
            }
            let account = match self
                .accounts
                .activate(&self.hub, grant.as_ref().unwrap_or(attempt), &settings)
                .await
            {
                Ok(selected) => selected,
                Err(err) => {
                    report.error = json!(err.to_string());
                    if !attempt["continue_thread"].is_null() {
                        break;
                    }
                    if index == 0 {
                        let quota = err.is::<crate::accounts::LoginLimited>();
                        if !quota {
                            options.clear();
                            if let Some(hop) = unavailable.take() {
                                options.push_back((1, hop));
                            }
                        }
                        if let Some((_, next)) = options.front() {
                            primary_limited = quota && routes.company;
                            held::transition(&stream, &settings, next, quota, primary_limited)
                                .await?;
                        }
                    }
                    continue;
                }
            };
            if voice::unavailable(attempt, &settings, &account) {
                report.error = json!("Voice requires a company subscription for its model");
                break;
            }
            settings["profile"] = json!(account.profile);
            settings["source"] = json!(account.source);
            settings["subscription"] = json!(account.subscription);
            let relay = self.integrations.start_turn(id, &settings).await?;
            if burst.is_some() {
                for key in ["TICOAI_GATEWAY_KEY", "SYNTHETIC_RELAY_TOKEN"] {
                    if let Some(marker) = relay.environment().get(key) {
                        burst_screen.add(marker);
                    }
                }
            }
            if matches!(settings["runtime"].as_str(), Some("claude" | "claude-code")) {
                settings["bot"] = attempt["bot"].clone();
                if let Some(version) = &account.claude_version {
                    ensure!(
                        settings["synthetic_integrations"].is_null()
                            || settings["synthetic_integrations"].is_object(),
                        "invalid fixture fields"
                    );
                    settings["synthetic_integrations"]["claude_version"] = json!(version);
                }
            }
            if authority.constrain(|deadline| relay.limit(deadline)) {
                gateway_limited = true;
                stream.append("diagnostic",json!({"text":"Tico Gateway limits the turn to 24 hours from when it received its key, including time to finish."})).await?;
            }
            if authority.expired() {
                expired_before_launch = true;
                break;
            }
            flight::mark(&self.store, id, "prepared");
            let mut plan =
                match continuity::Plan::open(&self.store, &placed, &mut settings, index > 0) {
                    Ok(value) => value,
                    Err(err) if err.is::<continuity::LostThread>() => {
                        acknowledged = self
                            .start(
                                id,
                                &json!({"thread_id":attempt["continue_thread"]}),
                                &mut admission,
                                &mut control,
                            )
                            .await?;
                        report.outcome = "interrupted";
                        report.error = json!("continuation thread unavailable");
                        break;
                    }
                    Err(err) => return Err(err),
                };
            let mut call = voice::Call::from_attempt(attempt);
            if let Some(call) = &mut call {
                call.bind(&self.store, &placed, &mut settings)?;
            } else {
                plan.assign_thread();
            }
            admission.resumable = plan.resumable() || call.is_some();
            flight::mark(&self.store, id, "placed");
            if !first && !admission.gate.begin(admission.resumable) {
                report.outcome = "interrupted";
                break;
            }
            let keep = grant.is_none()
                && !checkout.as_ref().is_some_and(|c| c.is_pass())
                && call.is_none()
                && plan.keep
                && !space.disposable()
                && relay.environment().is_empty();
            let key = plan.key.clone();
            let writer_lane = plan.writer_lane().to_owned();
            flight::mark(&self.store, id, "harness_started");
            let staged = skills.stage().await;
            let skill_dir = staged.as_ref().map(|s| s.directory().to_owned());
            if let Some(dir) = &skill_dir {
                crate::services::configure_skills(&mut settings, dir);
            }
            flight::mark(&self.store, id, "skills_ready");
            if authority.expired() {
                expired_before_launch = true;
                break;
            }
            if first && !admission.start.acquire(self, id, &mut control).await? {
                stream.abort().await;
                return self.unstarted(id, &control, held.is_some()).await;
            }
            let paths = space.paths(
                &key,
                checkout.as_ref().map(|c| c.directory.as_path()),
                relay.environment().contains_key("TICOAI_GATEWAY_URL"),
            )?;
            let folder = paths.folder.as_path();
            let runtime = settings["runtime"].as_str().context("runtime missing")?;
            let codex = runtime == "codex";
            if !keep {
                self.keeper.lock().unwrap().discard(&writer_lane);
            }
            let acquired = tokio::select! {
                biased;
                _ = control.wait_for(|state| *state != Control::Run) => None,
                result = tokio::time::timeout(Duration::from_secs(6), Keeper::acquire(&self.keeper, &writer_lane, !codex)) => Some(result),
            };
            let candidate = match acquired {
                Some(Ok(Ok(child))) => child,
                None => {
                    if first && !acknowledged {
                        stream.abort().await;
                        return self.unstarted(id, &control, held.is_some()).await;
                    }
                    break;
                }
                _ => {
                    stream.append("diagnostic",json!({"text":"Previous provider exit unconfirmed. No replacement started."})).await?;
                    break;
                }
            };
            let mut warm = if codex {
                if let Some(mut previous) = candidate {
                    let ready = tokio::select! {
                        biased;
                        _ = control.wait_for(|v| *v != Control::Run) => false,
                        ready = previous.output.settle_codex(&mut previous.adapter) => ready,
                    };
                    if ready && previous.alive() {
                        previous.stderr.new_turn();
                        Some(previous)
                    } else {
                        // Do not open the same transcript until the old writer is gone.
                        if !self.stop_previous(&writer_lane, previous, &stream).await? {
                            break;
                        }
                        if *control.borrow() != Control::Run {
                            if first && !acknowledged {
                                stream.abort().await;
                                return self.unstarted(id, &control, held.is_some()).await;
                            }
                            break;
                        }
                        None
                    }
                } else {
                    None
                }
            } else {
                candidate
            };
            if let Some(previous) = &mut warm
                && (!previous.directories.current(&paths)
                    || previous.transcript_missed(&paths.home).await)
            {
                let stale = warm.take().unwrap();
                if !self.stop_previous(&writer_lane, stale, &stream).await? {
                    break;
                }
            }
            let mut reused = false;
            let cut = self.synthetic_faults && codex;
            if cut
                && settings["synthetic_case"] == "exit-while-parked"
                && let Some(previous) = &mut warm
            {
                previous.child.kill().await?;
            }
            // A replacement cannot take ownership of the task until its
            // provider confirms the new session to the negotiated hub.
            let original = if first
                && self.threads.lock().unwrap().thread
                && call.is_none()
                && plan.resumable()
                && matches!(runtime, "codex" | "pi" | "claude" | "claude-code")
            {
                settings["thread_id"].as_str().map(str::to_owned)
            } else {
                None
            };
            let maintenance = call.is_none()
                && settings["compact_first"] == true
                && settings["thread_id"].is_string()
                && attempt["message"]["refs"]["command"].is_null()
                && matches!(runtime, "codex" | "pi" | "claude" | "claude-code");
            let mut worker = if let Some(w) = warm.as_mut()
                && w.login_stamp == Some(account.stamp())
                && account.current()
                && (w.skills == skill_dir || (runtime == "codex" && w.adapter.confirmed()))
                && w.plan_home.as_ref().map(|h| h.slot) == account.antigravity_slot
                && w.adapter.acp_compatible(&settings)
                && w.adapter.codex_compatible(&settings)
                && w.adapter.same_claude_release(&settings)
                && w.directories.current(&paths)
                && w.child.try_wait()?.is_none()
            {
                w.adapter.refresh_pi_effort(&settings);
                w.adapter.refresh_codex_skills(&settings);
                reused = true;
                warm.take().unwrap()
            } else {
                // A changed model can point at the same conversation.
                // Retire its previous writer before opening it again.
                if let Some(previous) = warm.take()
                    && !self.stop_previous(&writer_lane, previous, &stream).await?
                {
                    break;
                }
                let home = account
                    .antigravity_slot
                    .map(|slot| antigravity::Home::new(&self.store, slot))
                    .transpose()?;
                let adapter = match &home {
                    Some(plan) => plan.adapter(settings.clone(), folder)?,
                    None => Adapter::new(runtime, settings.clone())?,
                };
                if authority.expired() {
                    expired_before_launch = true;
                    break;
                }
                // Claude already knows its thread ID. Wait for admission before
                // allocating a cold child unless a maintenance call needs it.
                if first && !maintenance && matches!(runtime, "claude" | "claude-code") {
                    let started =
                        json!({"thread_id":original.as_deref().or_else(||adapter.thread_id())});
                    if !self
                        .start(id, &started, &mut admission, &mut control)
                        .await?
                    {
                        stream.abort().await;
                        return self.unstarted(id, &control, held.is_some()).await;
                    }
                    acknowledged = true;
                }
                if acknowledged
                    && !admission
                        .start
                        .ready_after_ack(&self.pressure, &mut control)
                        .await
                {
                    report.outcome = "interrupted";
                    report.error = Value::Null;
                    if let Control::Stop(reason) = &*control.borrow() {
                        report.text.clone_from(reason);
                    }
                    break;
                }
                if authority.expired() {
                    expired_before_launch = true;
                    break;
                }
                match Worker::launch(
                    &paths,
                    &settings,
                    &relay,
                    self.python_pi,
                    adapter,
                    home,
                    self.limits.launch(id),
                ) {
                    Ok(mut worker) => {
                        worker.login_stamp = Some(account.stamp());
                        worker
                    }
                    Err(error) if error.is::<NotSpawned>() && acknowledged && first => {
                        // No prompt reached this provider. Keep the accepted
                        // admission and never mark a spawn error as a quota hold.
                        account.finish(&self.hub, id).await?;
                        report.outcome = "failed";
                        report.error = json!("Provider process could not be started");
                        if *control.borrow() != Control::Run
                            || call.is_some()
                            || !continuity::may_fallback(attempt, true, false, false)
                            || index != 0
                        {
                            break;
                        }
                        let Some(hop) = unavailable.take() else { break };
                        held::transition(&stream, &settings, &hop, false, false).await?;
                        options.clear();
                        options.push_back((1, hop));
                        first = false;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            worker.attach_capture(&capture, &settings);
            admission.start.allocated();
            if worker.claude && !reused {
                flight::mark(&self.store, id, "claude_spawned");
            }
            flight::mark(&self.store, id, "harness_spawned");
            flight::fact(&self.store, id, "runtime", settings["runtime"].clone());
            report.meter.begin(&settings);
            let mut compacted = false;
            if maintenance {
                let note = json!({"text":"Compacting the saved session before this turn."});
                if let Err(error) = stream.append("diagnostic", note).await {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    return Err(error);
                }
                let result = tokio::select! {
                    biased;
                    _=control.wait_for(|v|*v!=Control::Run)=>None,
                    result=worker.compact(&self.store,id,&mut report)=>Some(result),
                };
                match result {
                    None => {
                        self.keeper.lock().unwrap().retire(&writer_lane, worker);
                        stream.abort().await;
                        return self.unstarted(id, &control, held.is_some()).await;
                    }
                    Some(Ok(())) => compacted = true,
                    Some(Err(_)) if settings["require_existing_session"] == true => {
                        self.keeper.lock().unwrap().retire(&writer_lane, worker);
                        acknowledged = self
                            .start(
                                id,
                                &json!({"thread_id":attempt["continue_thread"]}),
                                &mut admission,
                                &mut control,
                            )
                            .await?;
                        report.outcome = "interrupted";
                        report.error = json!("Continuation cannot be compacted safely");
                        break;
                    }
                    Some(Err(error)) => {
                        // The old process may still be writing this session.
                        if !self.stop_previous(&writer_lane, worker, &stream).await? {
                            break;
                        }
                        if *control.borrow() != Control::Run {
                            break;
                        }
                        let detail = match error.to_string().as_str() {
                            "context too large" => "context too large",
                            _ => "compaction did not finish successfully",
                        };
                        stream.append("diagnostic", json!({
                            "text":format!("The saved session could not be compacted ({detail}). Starting a new session.")
                        })).await?;
                        plan.replace_after_compaction(detail);
                        settings.as_object_mut().unwrap().remove("thread_id");
                        let adapter = Adapter::new(
                            settings["runtime"].as_str().context("runtime missing")?,
                            settings.clone(),
                        )?;
                        expired_before_launch = authority.expired();
                        if expired_before_launch || *control.borrow() != Control::Run {
                            break;
                        }
                        worker = Worker::launch(
                            &paths,
                            &settings,
                            &relay,
                            self.python_pi,
                            adapter,
                            None,
                            self.limits.launch(id),
                        )?;
                        worker.login_stamp = Some(account.stamp());
                        worker.attach_capture(&capture, &settings);
                        reused = false;
                    }
                }
                if first && !admission.start.acquire(self, id, &mut control).await? {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    stream.abort().await;
                    return self.unstarted(id, &control, held.is_some()).await;
                }
            }
            let mut late_text = String::new();
            if let Some(previous) = worker.output.take_late() {
                for reply in previous.replies {
                    if *control.borrow() != Control::Run {
                        break;
                    }
                    worker.send(&reply).await?;
                }
                late_text = previous.text;
            }
            worker.skills = skill_dir;
            // Flight facts retain the first observation. Only the child
            // which will receive this prompt determines the warm result.
            flight::fact(&self.store, id, "warm", json!(reused));
            let opening = match &call {
                Some(_) if !worker.claude => worker.adapter.open_voice(),
                Some(c) => worker.adapter.begin(&c.primer(true)),
                None => {
                    let mut prompt = plan.prompt(&placed);
                    if worker.claude
                        && let Some(shells) = &self.shells
                        && let Some(thread) = worker.adapter.thread_id()
                        && let Some(note) = shells
                            .watch
                            .note(attempt["bot"].as_str().unwrap_or_default(), thread)?
                    {
                        prompt.push_str("\n\n");
                        prompt.push_str(&note);
                    }
                    worker.adapter.begin_codex(&prompt, &plan.standing())
                }
            };
            // ACP has separate initialization and session request deadlines.
            // Admission can still be withdrawn while an open is pending.
            let setup_deadline = if worker.adapter.acp_open_deadline().is_some() {
                authority.deadline()
            } else {
                Instant::now() + Duration::from_secs(30)
            };
            let prepared = tokio::select! {
                biased;
                _=control.wait_for(|v| *v!=Control::Run)=>None,
                result=tokio::time::timeout_at(setup_deadline,worker.open_session(opening,&self.store,id))=>Some(result),
            };
            let mut effects = match prepared {
                None => {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    stream.abort().await;
                    return self.unstarted(id, &control, held.is_some()).await;
                }
                Some(Ok(Ok(OpenOutcome::Ready(effects)))) => effects,
                Some(_) if worker.adapter.codex_requirement().is_some() => {
                    requirement = worker.adapter.codex_requirement().map(str::to_owned);
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    account.finish(&self.hub, id).await?;
                    break;
                }
                Some(_) if !acknowledged && settings["require_existing_session"] == true => {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    account.finish(&self.hub, id).await?;
                    acknowledged = self
                        .start(
                            id,
                            &json!({"thread_id":attempt["continue_thread"]}),
                            &mut admission,
                            &mut control,
                        )
                        .await?;
                    report.outcome = "interrupted";
                    report.error = json!("continuation thread unavailable");
                    break;
                }
                Some(Ok(Ok(OpenOutcome::Failed(failed_effects)))) => {
                    let refusal_note = worker.adapter.codex_refusal().map(str::to_owned);
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    let failed = failed_effects.into_iter().find_map(|effect| match effect {
                        Effect::Event(event) if event["kind"] == "turn_failed" => Some(event),
                        _ => None,
                    });
                    if let Some(ev) = failed {
                        let _ = account.try_record(&ev);
                        account.finish(&self.hub, id).await?;
                        let sign_in_refused = ev["code"] == "api_error_401"
                            || ev["auth_rejected"] == true
                            || ev["class"] == "permission_error";
                        let limit = ev["limit"] == true;
                        if sign_in_refused || limit {
                            if index > 0
                                && !acknowledged
                                && let Some(hold) = &held
                            {
                                hold.announce(&stream).await?;
                            }
                            let mut payload = ev.clone();
                            if let Some(obj) = payload.as_object_mut() {
                                obj.remove("kind");
                            }
                            stream.append("error", payload).await?;
                            let mut failed_report = Report {
                                meter: std::mem::take(&mut report.meter),
                                inputs_seen: std::mem::take(&mut report.inputs_seen),
                                undelivered: std::mem::take(&mut report.undelivered),
                                outcome: "failed",
                                error: ev["error"].clone(),
                                limit,
                                resets_at: ev["resets_at"].as_str().map(str::to_owned),
                                failure: ev["class"].as_str().map(|kind| {
                                    json!({
                                        "kind":kind,"code":ev["code"],"retryable":ev["retryable"],
                                        "capacity":limit && ev["capacity"]==true
                                    })
                                }),
                                ..Default::default()
                            };
                            if index == 0
                                && grant.is_none()
                                && call.is_none()
                                && continuity::may_fallback(attempt, true, false, false)
                            {
                                if !limit {
                                    options.clear();
                                    if let Some(hop) = unavailable.take() {
                                        options.push_back((1, hop));
                                    }
                                }
                                if let Some((_, next)) = options.front() {
                                    primary_limited = limit && routes.company;
                                    held::transition(
                                        &stream,
                                        &settings,
                                        next,
                                        limit,
                                        primary_limited,
                                    )
                                    .await?;
                                    report.meter = std::mem::take(&mut failed_report.meter);
                                    report.inputs_seen =
                                        std::mem::take(&mut failed_report.inputs_seen);
                                    report.undelivered =
                                        std::mem::take(&mut failed_report.undelivered);
                                    primary_refusal = Some(failed_report);
                                    continue;
                                }
                            }
                            if index > 0 {
                                fallback = settings["harness"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .or_else(|| settings["runtime"].as_str())
                                    .map(|s| json!(s));
                            }
                            report = failed_report;
                            prestart_failed = true;
                            break;
                        }
                    } else {
                        account.finish(&self.hub, id).await?;
                    }
                    if index > 0
                        && let Some(mut saved) = primary_refusal.take()
                    {
                        saved.meter = std::mem::take(&mut report.meter);
                        saved.inputs_seen = std::mem::take(&mut report.inputs_seen);
                        saved.undelivered = std::mem::take(&mut report.undelivered);
                        report = saved;
                        fallback = None;
                        prestart_failed = true;
                    } else {
                        report.outcome = "failed";
                        report.error = json!(
                            refusal_note
                                .as_deref()
                                .unwrap_or("Provider session could not be opened")
                        );
                    }
                    break;
                }
                Some(_) => {
                    let refusal_note = worker.adapter.codex_refusal().map(str::to_owned);
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    account.finish(&self.hub, id).await?;
                    if index > 0
                        && let Some(mut saved) = primary_refusal.take()
                    {
                        saved.meter = std::mem::take(&mut report.meter);
                        saved.inputs_seen = std::mem::take(&mut report.inputs_seen);
                        saved.undelivered = std::mem::take(&mut report.undelivered);
                        report = saved;
                        fallback = None;
                        prestart_failed = true;
                    } else {
                        report.outcome = "failed";
                        report.error = json!(
                            refusal_note
                                .as_deref()
                                .unwrap_or("Provider session could not be opened")
                        );
                    }
                    break;
                }
            };
            if call.is_none() {
                worker
                    .adapter
                    .codex_replacement_prompt(&mut effects, |reason| {
                        plan.restart_prompt(&placed, reason)
                    });
                worker
                    .adapter
                    .acp_replacement_prompt(&mut effects, || plan.replacement_prompt(&placed));
                if !late_text.is_empty() && worker.adapter.active() {
                    effects.extend(worker.adapter.acp_prefix(late_text));
                }
            }
            if first {
                let started = json!({"thread_id":original.as_deref().or_else(||plan.thread(worker.adapter.thread_id()))});
                if !acknowledged
                    && !self
                        .start(id, &started, &mut admission, &mut control)
                        .await?
                {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    stream.abort().await;
                    return self.unstarted(id, &control, held.is_some()).await;
                }
                acknowledged = true;
                primary_refusal = None;
                if let Some(hold) = &held {
                    hold.announce(&stream).await?;
                }
                stream.append("status", json!({"waiting":""})).await?;
                if self.synthetic_faults && settings["synthetic_case"] == "worker-panic" {
                    panic!("synthetic worker fault");
                }
                if let Some(note) = checkout.as_ref().and_then(|c| c.warning.as_ref()) {
                    stream.append("diagnostic", json!({"text": note})).await?;
                }
            }
            if let Some(delivery) = staged {
                delivery.landed().await;
            }
            let mut prior = std::mem::take(&mut report);
            report = Report {
                logical_thread: plan.thread(None).map(str::to_owned),
                pairing: plan.pairing(),
                first_session: if call.is_none() && !plan.keeps_thread() {
                    plan.first_session()
                } else {
                    None
                },
                meter: std::mem::take(&mut prior.meter),
                account: Some(account),
                inputs_seen: std::mem::take(&mut prior.inputs_seen),
                undelivered: std::mem::take(&mut prior.undelivered),
                ..Default::default()
            };
            let handoff_flags = *self.threads.lock().unwrap();
            match handoff::Handoff::begin(
                &self.hub,
                handoff_flags,
                id,
                &worker.adapter,
                &plan,
                index > 0,
                original.as_deref(),
            )
            .await
            {
                Ok(started) => report.handoff = started,
                Err(error) if error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) => {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    return Err(error);
                }
                Err(_) => {
                    self.keeper.lock().unwrap().retire(&writer_lane, worker);
                    if let Some(account) = report.account.take() {
                        account.finish(&self.hub, id).await?;
                    }
                    report.outcome = "failed";
                    report.error = json!("Fallback session could not be reserved");
                    break;
                }
            }
            had_provider = true;
            if cut && reused && settings["synthetic_case"] == "exit-after-start" {
                worker.child.kill().await?;
            }
            // A retained server can disappear during hub admission. Once
            // admitted, do not send or replay its prompt in another process.
            if reused && codex && worker.child.try_wait()?.is_some() {
                let failure = worker.finish_exit().await?;
                worker
                    .apply(failure, &stream, &mut report, &self.store, id)
                    .await?;
            } else if worker.adapter.acp_selection_failed() {
                worker
                    .apply(effects, &stream, &mut report, &self.store, id)
                    .await?;
            } else if let Some(call) = call {
                call.run(
                    self,
                    &mut worker,
                    &stream,
                    &mut control,
                    (id, effects),
                    &mut report,
                )
                .await?;
            } else {
                // No prompt or goal request may leave the runner after cancellation
                // during a slow hub lookup.
                let effects = tokio::select! {
                    biased;
                    _ = control.wait_for(|v| *v != Control::Run) => Vec::new(),
                    effects = worker.adapter.sync_goal(&self.hub, attempt, plan.native_goal(), effects) => effects,
                };
                worker
                    .adapter
                    .track_goal(&self.goals, &key, &attempt["message"]);
                worker.adapter.refresh_after_compaction(plan.restore());
                self.drive(
                    &mut worker,
                    &stream,
                    &mut control,
                    &wake,
                    (
                        id,
                        effects,
                        authority,
                        Relaunch {
                            paths: &paths,
                            settings: &settings,
                            relay: &relay,
                            capture: &capture,
                            attempt,
                            placed: &placed,
                            key: &key,
                            keep,
                            plan: &mut plan,
                        },
                    ),
                    &mut report,
                )
                .await?;
            }
            let lost = *control.borrow() == Control::Lost;
            if !lost && let Some(handoff) = report.handoff.take() {
                handoff.finish(&worker.adapter).await?;
            }
            if !lost
                && report.outcome == "completed"
                && !space.disposable()
                && !checkout.as_ref().is_some_and(|c| c.is_pass())
                && (settings["files"]["publish"].is_array()
                    || settings["synthetic_integrations"]["files"] == true)
            {
                self.integrations
                    .publish_completed(attempt, folder, &settings, checkout.as_ref())
                    .await;
            }
            let after_action = report.busy.is_some() && (report.used_tool || report.spoke);
            if after_action {
                report.limit = false;
            }
            if report.limit
                && settings["model"]
                    .as_str()
                    .is_some_and(|model| model.starts_with("tico-"))
            {
                report.resets_at = report
                    .resets_at
                    .or_else(|| relay.limit_reset().map(|t| t.to_rfc3339()));
            }
            if !lost && let Some(account) = report.account.take() {
                if !after_action
                    && report.outcome == "failed"
                    && let Some(busy) = &report.busy
                {
                    account.try_record(busy)?;
                }
                account.finish(&self.hub, id).await?;
            }
            if !lost && let Some(reason) = worker.adapter.codex_requirement() {
                requirement = Some(reason.to_owned());
                if prior.limit {
                    prior.meter = report.meter;
                    prior.inputs_seen = report.inputs_seen;
                    prior.undelivered = report.undelivered;
                    report = prior;
                }
                break;
            }
            if report.outcome == "completed" {
                let (context, compacted) = worker.adapter.prompt_context();
                // A replacement confirms the binding, but its first resumed prompt
                // must repeat all instructions before we can shorten one again.
                plan.context(context, compacted || worker.adapter.claude_restored());
            }
            if worker.adapter.restored() {
                plan.refreshed();
            }
            plan.set_native_goal(worker.adapter.goal_revision());
            let thread = worker
                .adapter
                .thread_id()
                .filter(|_| worker.adapter.confirmed());
            let drained_goal = if matches!(*control.borrow(), Control::Drain { safe: true }) {
                report.drained_goal.take()
            } else {
                None
            };
            let broken = report.outcome == "failed" && worker.adapter.acp_broken();
            let unsaved = held::save(&mut plan, thread, &report, broken, drained_goal)?;
            if let Some(text) = unsaved {
                stream.append("diagnostic", json!({"text":text})).await?;
            }
            notes = plan.notes();
            if index == 0 {
                primary_limited = report.limit && routes.company;
            } else {
                fallback = Some(settings["harness"].clone());
            }
            session = held::describe(&plan, compacted);
            if worker.adapter.voice_resumed() {
                session = json!({"kind":"resumed","why":null,"detail":null});
            }
            // A desired response can change while the provider is running.
            // Check support at the point we decide whether to continue.
            let features = *self.threads.lock().unwrap();
            let has_text = !report.text.is_empty() || !report.partial.is_empty();
            if !lost
                && unsaved.is_none()
                && features.source
                && ((report.limit && (report.used_tool || has_text))
                    || (features.capacity && after_action))
            {
                source_continuation = plan.source(thread);
            }
            report.continues = !lost
                && unsaved.is_none()
                && features.capacity
                && after_action
                && report.outcome == "failed"
                && thread.is_some()
                && (plan.resumable() || source_continuation.is_some())
                && report.busy.as_ref().is_some_and(|failure| {
                    settings["runtime"] != "codex" || worker.adapter.can_retry_capacity(failure)
                });
            let ended_interrupt = settings["runtime"] == "codex"
                && report.outcome == "interrupted"
                && report.provider_ended
                && thread.is_some()
                && report.undelivered.is_empty();
            if !lost
                && unsaved.is_none()
                && keep
                && (report.outcome == "completed" || ended_interrupt)
                && !report.ended_on_wait
                && worker.adapter.codex_parkable()
                && worker.adapter.claude_unkept().is_none()
                && worker.adapter.phase() == Phase::Ended
                && worker.child.try_wait()?.is_none()
                && !worker.transcript_missed(&paths.home).await
            {
                if first
                    && !plan.is_side()
                    && matches!(settings["runtime"].as_str(), Some("antigravity" | "agy"))
                    && let Some(provider) = worker.adapter.thread_id()
                {
                    worker.output.watch_late(late_reply::Late::new(
                        self.hub.clone(),
                        attempt,
                        provider,
                        &worker.relay_keys,
                    )?);
                }
                worker.capture = None;
                worker.last_attempt = id.to_owned();
                parked = Some((writer_lane, worker));
            } else if codex {
                let diagnostic = worker
                    .retire(self.codex_reaper, &self.keeper, &writer_lane)
                    .await;
                if !lost
                    && *control.borrow() != Control::Lost
                    && let Some(row) = diagnostic
                {
                    stream.append("diagnostic", row).await?;
                }
            } else {
                self.keeper.lock().unwrap().retire(&writer_lane, worker);
            }
            if lost
                || !held::may_move(attempt, &report, source_continuation.is_some())
                || report.meter.full()
            {
                break;
            }
            let Some((_, next)) = options.front() else {
                break;
            };
            held::transition(&stream, &settings, next, true, routes.company).await?;
            first = false;
        }
        if !had_provider
            && !acknowledged
            && let Some(mut saved) = primary_refusal.take()
        {
            saved.meter = std::mem::take(&mut report.meter);
            saved.inputs_seen = std::mem::take(&mut report.inputs_seen);
            saved.undelivered = std::mem::take(&mut report.undelivered);
            report = saved;
            fallback = None;
            prestart_failed = true;
        }
        let writable = !space.disposable() && *control.borrow() == Control::Run;
        let pass = checkout.as_ref().is_some_and(|c| c.is_pass());
        if let Some(selected) = &checkout
            && pass
            && writable
        {
            let text = match selected.discard_pass().await {
                Ok(changes) if changes.is_empty() => "Memory pass left no changes.".to_owned(),
                Ok(changes) => format!("Discarded {} memory pass changes.", changes.len()),
                Err(_) => "Could not inspect the disposable memory pass.".to_owned(),
            };
            stream.append("diagnostic", json!({"text":text})).await?;
        }
        if burst.is_some()
            && acknowledged
            && let Some(selected) = &checkout
            && (!writable || selected.publish_burst(&burst_screen).await.is_err())
        {
            burst_problem = Some("unpublished");
            continuity::settle(&self.store, id, false)?;
        }
        if let Some(selected) = &checkout
            && burst.is_none()
            && report.outcome == "completed"
            && writable
            && !pass
            && matches!(
                attempt["config"]["shared"],
                Value::Null | Value::Bool(false)
            )
            && attempt["config"]["shared_from"]
                .as_str()
                .is_none_or(str::is_empty)
            && selected
                .finish_memory(id, attempt["config"]["stateless"] == true)
                .await
                .is_err()
        {
            stream
                .append(
                    "diagnostic",
                    json!({"text":"Memory changes remain in the local checkout for review."}),
                )
                .await?;
        }
        drop(checkout);
        if burst.is_none()
            && acknowledged
            && !pass
            && !space.disposable()
            && *control.borrow() == Control::Run
        {
            self.catalog.finish(attempt).await;
        }
        flight::mark(&self.store, id, "model_done");
        // Ordinary preparation failures return the unstarted grant.
        if expired_before_launch {
            if !acknowledged && let Some(hold) = &held {
                hold.unavailable(&stream, &mut report, None).await?;
            } else {
                let reason = if gateway_limited {
                    "Tico Gateway run time limit reached"
                } else {
                    "Turn run time limit reached"
                };
                report.error = json!(reason);
                report.outcome = "interrupted";
                stream.append("error", json!({"error":reason})).await?;
            }
        } else if let Some(reason) = requirement.as_deref()
            && *control.borrow() == Control::Run
        {
            if let Some(hold) = &held {
                hold.unavailable(&stream, &mut report, Some(reason)).await?;
            } else {
                stream.append("error", json!({"error":reason})).await?;
                if !report.limit {
                    report.outcome = "failed";
                    report.error = json!(reason);
                    report.failure = Some(
                        json!({"kind":"validation_error","code":"codex_requirements","retryable":false,"capacity":false}),
                    );
                }
            }
        } else if !acknowledged {
            if prestart_failed {
                // Preserve the structured pre-start sign-in or quota refusal.
            } else if let Some(hold) = &held
                && *control.borrow() == Control::Run
            {
                hold.unavailable(&stream, &mut report, None).await?;
            } else {
                report.outcome = "interrupted";
            }
        }
        let usage = std::mem::take(&mut report.meter).finish(*self.usage_features.lock().unwrap());
        let completion_flags = *self.threads.lock().unwrap();
        let mut body = report.completion(completion_flags);
        if had_provider
            && completion_flags.run_pushes
            && attempt["task"]["id"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && let Ok(jobs) = crate::jobs::Jobs::new(&self.store.0)
        {
            // Save this observation with the result. Delivery retries must
            // not rescan the refs or read the next turn's desired flags.
            let listed =
                tokio::time::timeout(Duration::from_secs(2), self.hub.get("runners/me/worktrees"))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
            if let Ok(pushes) = tokio::time::timeout(
                Duration::from_secs(5),
                jobs.task_pushes(attempt, &listed, begun),
            )
            .await
                && !pushes.is_empty()
            {
                body["pushes"] = Value::Array(pushes);
            }
        }
        if let Some(problem) = burst_problem {
            body["burst_checkout"] = json!(problem);
            body["outcome"] = json!("interrupted");
        }
        if held.is_some() {
            body["primary_held"] = json!(true);
        }
        if let Some(usage) = usage {
            body["usage"] = usage;
        }
        if let Some(parent) = [
            &attempt["message"]["parent_message_id"],
            &attempt["conversation"]["parent_message_id"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|v| (1..=200).contains(&v.chars().count()))
        {
            body["parent_message_id"] = json!(parent);
        }
        if let Some(harness) = fallback {
            body["fallback"] = harness;
            if primary_limited {
                body["primary_limited"] = json!(true);
            }
        }
        if let Some(given) = notes
            && self
                .notes_enabled
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            body["notes"] = given;
        }
        if self
            .session_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
            && acknowledged
        {
            body["session"] = session;
        }
        let stopped = control.borrow().clone();
        if let Control::Drain { safe } = stopped
            && body["outcome"] == "interrupted"
        {
            if safe {
                stream
                    .append("status", json!({"yielded":"Drain deadline reached"}))
                    .await?;
                body["yielded"] = json!(true);
                body["text"] = json!("");
            } else {
                body["text"] = json!(
                    "Interrupted during drain. This session requires review before continuing."
                );
                stream
                    .append("diagnostic", json!({"text":body["text"]}))
                    .await?;
            }
        }
        if completion_flags.source
            && (body["limited"] == true || body["continues"] == true)
            && let Some(source) = source_continuation
        {
            body["source_continuation"] = source;
        }
        body = self.snapshot(body);
        flight::fact(&self.store, id, "outcome", body["outcome"].clone());
        flight::mark(&self.store, id, "finished");
        if let Some(timings) = flight::timings(&self.store, id) {
            body["timings"] = timings;
        }
        let pending = self.store.pending(id)?;
        // Closing fixes the last sequence and starts the final upload. One
        // durable write then holds the complete body. Recovery still drains
        // the journal before it sends a saved result.
        let draining = stream.close().await;
        body["last_seq"] = json!(draining.last_seq());
        state::write(&pending, &body)?;
        flight::mark(&self.store, id, "saved");
        draining.finish().await?;
        flight::mark(&self.store, id, "flushed");
        let can_upload = *control.borrow() != Control::Lost;
        if can_upload {
            self.upload_failed_tools(Some(id)).await;
        }
        if can_upload && let Some(trace) = capture {
            trace.upload(&self.hub, id).await;
        }
        let accepted = self.complete(id, &body).await;
        if let Some((key, worker)) = parked {
            let phase = worker.adapter.phase();
            let mut pool = self.keeper.lock().unwrap();
            let lost = !matches!(accepted, Ok(true)) || *control.borrow() == Control::Lost;
            let refused = match pool.keep(&key, worker, phase, lost) {
                Ok(ticket) => pool.resolve(ticket, *control.borrow() == Control::Lost),
                Err(child) => Some(child),
            };
            if let Some(child) = refused {
                pool.retire(&key, child);
            }
        }
        accepted.map(|_| ())
    }

    async fn drive(
        &self,
        worker: &mut Worker,
        stream: &Stream,
        control: &mut watch::Receiver<Control>,
        wake: &Notify,
        request: (&str, Vec<Effect>, &authority::Authority, Relaunch<'_>),
        report: &mut Report,
    ) -> Result<()> {
        let (id, mut effects, authority, mut relaunch) = request;
        let mut inbox = inputs::Inbox::default();
        let mut monitor = worker.adapter.goal_monitor(&self.hub, id);
        let mut companion = None;
        let mut carrying = false;
        let mut poll = inputs::Cadence::new();
        let mut checking_goal = false;
        // One in-flight request, owned by this turn. Provider output and
        // interrupts remain readable while a quiet hub holds the response.
        let mut inputs = FuturesUnordered::new();
        let capacity_delay = if self.fast_capacity_fixture {
            worker.adapter.accelerate_codex_retry_fixture();
            Duration::from_millis(2)
        } else {
            Duration::from_secs(2)
        };
        let mut overloads = 0;
        let mut grace = None;
        let mut started = false;
        loop {
            if started && *control.borrow() == Control::Lost {
                return inbox
                    .lapse(
                        worker,
                        stream,
                        report,
                        (&self.store, id),
                        effects,
                        inputs.next(),
                    )
                    .await;
            }
            let running = grace.is_none() && *control.borrow() == Control::Run;
            if running
                && worker.claude
                && started
                && !worker.adapter.active()
                && let Some(batch) = self.restore_claude(worker, control, &mut relaunch).await
            {
                // Discard the failed batch before it reaches the report or the account.
                effects = batch;
                monitor = worker.adapter.goal_monitor(&self.hub, id);
                checking_goal = false;
            }
            if !worker.adapter.active() && grace.is_none() {
                worker.settle_commands(&mut effects, control).await;
            }
            worker
                .apply(
                    std::mem::take(&mut effects),
                    stream,
                    report,
                    &self.store,
                    id,
                )
                .await?;
            if !started {
                started = true;
                authority.read_started();
            }
            if *control.borrow() == Control::Lost {
                return inbox
                    .lapse(
                        worker,
                        stream,
                        report,
                        (&self.store, id),
                        Vec::new(),
                        inputs.next(),
                    )
                    .await;
            }
            for mid in worker.adapter.accepted_steers() {
                shared::input_phase(&self.store, id, &mid, "steered")?;
            }
            // A steer response is not proof of delivery. The matching main-thread
            // userMessage may arrive before that response or during interruption.
            let carried = carrying && worker.adapter.prompt_accepted();
            let mut next = 0;
            let mut refused = None;
            while next < report.undelivered.len() {
                let mid = &report.undelivered[next].0;
                if !carried && !worker.adapter.input_recorded(mid) {
                    next += 1;
                    continue;
                }
                shared::input_phase(&self.store, id, mid, "applied")?;
                let (mid, _) = report.undelivered.remove(next);
                if let Err(error) = self.acknowledge_input(id, &mid).await {
                    let stale = error.downcast_ref::<Refusal>().is_some_and(Refusal::lost);
                    if stale {
                        refused = Some(error);
                        break;
                    }
                    refused.get_or_insert(error);
                }
            }
            if let Some(error) = refused {
                if !error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) {
                    return Err(error);
                }
                authority.signal.send_replace(Control::Lost);
                return inbox
                    .lapse(
                        worker,
                        stream,
                        report,
                        (&self.store, id),
                        Vec::new(),
                        inputs.next(),
                    )
                    .await;
            }
            if carried {
                carrying = false;
            }
            // The hub can hand over a follow-up while the last provider
            // frame is arriving. Finish that read before closing this turn.
            if !worker.adapter.active()
                && !inputs.is_empty()
                && let Some(answer) = inputs::settle(inputs.next(), control).await
            {
                let answer: Result<Value> = answer;
                match answer {
                    Ok(body) => inbox.receive(&body, &mut worker.adapter, report)?,
                    Err(err) if err.downcast_ref::<Refusal>().is_some_and(Refusal::lost) => {
                        authority.signal.send_replace(Control::Lost);
                        return inbox
                            .lapse(
                                worker,
                                stream,
                                report,
                                (&self.store, id),
                                Vec::new(),
                                std::future::ready(None),
                            )
                            .await;
                    }
                    Err(_) => poll.failed(),
                }
            }
            inbox.update(
                &worker.adapter,
                report,
                grace.is_none() && *control.borrow() == Control::Run,
            );
            if grace.is_none() && *control.borrow() != Control::Run {
                if matches!(*control.borrow(), Control::Drain { safe: true }) {
                    report.drained_goal = worker.adapter.prepare_goal_drain();
                }
                if worker.adapter.active() {
                    grace = Some(Instant::now() + Duration::from_secs(2));
                    effects = worker.adapter.interrupt();
                    continue;
                }
            }
            if grace.is_none()
                && *control.borrow() == Control::Run
                && let Some(batch) = worker.adapter.advance_goal(report.outcome == "completed")
            {
                effects = batch;
                continue;
            }
            if !worker.adapter.active() {
                let running = grace.is_none() && *control.borrow() == Control::Run;
                if running
                    && let Some(retry) = worker
                        .capacity_retry(&mut overloads, capacity_delay, report, stream, control)
                        .await?
                {
                    effects = retry;
                    continue;
                }
                if report.outcome == "completed"
                    && !worker.adapter.goal_controlled()
                    && worker.adapter.pause_note().is_none()
                    && !report.undelivered.is_empty()
                    && !carrying
                    && grace.is_none()
                    && *control.borrow() == Control::Run
                {
                    let followup = report
                        .undelivered
                        .iter()
                        .map(|(_, text)| text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    for (mid, _) in &report.undelivered {
                        shared::input_phase(&self.store, id, mid, "dispatching")?;
                    }
                    carrying = true;
                    report.refused = false;
                    report.provider_ended = false;
                    report.outcome = "";
                    report.text.clear();
                    report.partial.clear();
                    effects = worker.adapter.begin_followup(&followup);
                    continue;
                }
                break;
            }
            let timer = worker.adapter.goal_timer();
            let watching = grace.is_none() && worker.adapter.goal_running();
            checking_goal &= watching;
            let can_poll = grace.is_none()
                && !carrying
                && !inbox.waiting()
                && !report.refused
                && worker.adapter.pause_note().is_none()
                && !worker.adapter.goal_controlled();
            if inbox.waiting()
                && !worker.adapter.steer_pending()
                && grace.is_none()
                && *control.borrow() == Control::Run
            {
                if let Err(error) = inbox.dispatch(self, id, worker, stream, report).await {
                    if !error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) {
                        return Err(error);
                    }
                    authority.signal.send_replace(Control::Lost);
                }
                effects = Vec::new();
                continue;
            }
            let shell_due = worker.adapter.claude_wait_deadline();
            if shell_due.is_some()
                && companion.is_none()
                && self.shells.is_some()
                && matches!(
                    relaunch.settings["synthetic_case"].as_str(),
                    Some("claude-shell" | "claude-unmatched-shell")
                )
            {
                companion = Some(background::launch()?);
            }
            let claude_due = worker
                .adapter
                .claude_deadline()
                .filter(|due| shell_due.is_none_or(|shell| *due < shell));
            let acp_due = worker.adapter.acp_silence_deadline();
            let codex_due = worker.adapter.codex_retry_deadline();
            // A confirmed Codex interruption may end after the ordinary
            // process grace. Keep reading its output while the lease lasts.
            let stop_by = grace.map(|short| {
                if relaunch.keep
                    && !matches!(*control.borrow(), Control::Drain { .. })
                    && let Some(by) = worker.adapter.codex_stop_deadline()
                {
                    short.max(by.min(authority.deadline()))
                } else {
                    short
                }
            });
            effects = tokio::select! {
                _=async{if let Some(at)=codex_due{sleep_until(at).await}},if grace.is_none() && codex_due.is_some()=>{
                    worker.adapter.expire_codex_retries()
                },
                _=async{if let Some(at)=acp_due{sleep_until(at).await}},if grace.is_none() && acp_due.is_some()=>{
                    worker.adapter.acp_silence()
                },
                _=async{if let Some(at)=shell_due{sleep_until(at).await}},if grace.is_none() && shell_due.is_some()=>{
                    if *control.borrow()!=Control::Run {continue;}
                    let Some(mut held) = worker.adapter.claude_wait_expired() else {continue;};
                    let until=authority.deadline();
                    if let Some(child)=companion.as_mut()
                        && child.try_wait()?.is_none()
                        && let Some(pid)=child.id()
                        && let Some(shell)=held.shells.iter_mut().find(|s|s.task_id=="fixture-job") {
                        shell.retain(pid, "fixture/tasks/fixture-job.output");
                    }
                    let (mut events, kept)=worker.adapter.claude_wait_finish(held);
                    report.ended_on_wait=true;
                    if let (Some(shells), Some(held))=(&self.shells,kept)
                        && held.shells.iter().any(|s|s.retained())
                        && let Some(child)=companion.take() {
                        shells.keep(relaunch.attempt, worker.adapter.thread_id().unwrap_or_default(), held.record(), until, child)?;
                    }
                    let remaining=until.saturating_duration_since(Instant::now());
                    for event in &mut events {
                        if let Effect::Event(row)=event && row["background_wait"].is_object() {
                            row["background_wait"]["minutes_saved"]=json!(remaining.as_secs()/60);
                            row["background_wait"]["until"]=json!((chrono::Utc::now()+remaining).to_rfc3339());
                        }
                    }
                    events
                },
                _=async{if let Some(at)=claude_due{sleep_until(at).await}},if grace.is_none() && claude_due.is_some()=>{
                    if let Some(done) = worker.adapter.claude_summary_ready() {
                        done
                    } else {
                        let _=worker.child.kill().await;
                        worker.adapter.claude_timeout()
                    }
                },
                _=inbox.timeout(),if grace.is_none() && worker.adapter.steer_pending()=>{
                    let _=worker.child.kill().await;
                    worker.adapter.exit(-1,"Provider steer response timed out")
                },
                result=worker.receive(&self.store,id)=>match result? {
                    Some(effects)=>worker.gather(effects,&self.store,id,report,control).await,
                    None=>worker.finish_exit().await?,
                },
                _=timer,if grace.is_none()=>Vec::new(),
                latest=monitor.next(),if checking_goal=>{
                    checking_goal=false;
                    match latest {
                        Err(error) if error.is::<LeaseLost>() => {
                            authority.signal.send_replace(Control::Lost);
                            Vec::new()
                        }
                        Ok(_) if *control.borrow() != Control::Run => Vec::new(),
                        Ok(latest) => {
                            let effects = worker.adapter.check_goal(&latest);
                            if can_poll && !worker.adapter.goal_controlled() {
                                inputs.push(self.read_inputs(id));
                            }
                            effects
                        }
                        Err(_) => {
                            poll.failed();
                            Vec::new()
                        }
                    }
                },
                _=control.changed()=>Vec::new(),
                _=async{if let Some(t)=stop_by{sleep_until(t).await}},if stop_by.is_some()=>{
                    let _=worker.child.kill().await;
                    worker.adapter.exit(-1,"")
                }
                _=sleep_until(poll.next),if (can_poll || watching) && inputs.is_empty() && !checking_goal=>{
                    if poll.tick(self.integrations.turn_stream_live(),wake) {
                        checking_goal=watching;
                        // A stale goal or a lost lease must end this step
                        // before any message can be handed over.
                        if can_poll && !watching {
                            inputs.push(self.read_inputs(id));
                        }
                    }
                    Vec::new()
                },
                Some(answer)=inputs.next(),if can_poll && !inputs.is_empty()=>{
                    if answer.as_ref().is_err_and(|e| e.downcast_ref::<Refusal>().is_some_and(Refusal::lost)) {
                        authority.signal.send_replace(Control::Lost);
                    } else if let Ok(body)=answer{
                        inbox.receive(&body,&mut worker.adapter,report)?;
                    } else {
                        poll.failed();
                    }
                    Vec::new()
                },
            }
        }
        if let Some(child) = companion.take() {
            let stopped = background::stop_unkept(child).await;
            if *control.borrow() != Control::Lost {
                let info = match stopped {
                    Ok(Some(report)) => Some(report.diagnostic),
                    Ok(None) => None,
                    Err(_) => Some(
                        json!({"text":"Process cleanup incomplete. Could not confirm the background command stopped."}),
                    ),
                };
                if let Some(info) = info {
                    stream.append("diagnostic", info).await?;
                }
            }
        }
        authority.read_finished();
        inbox.close(report, &self.store, id)?;
        if worker.adapter.goal_controlled() {
            report.outcome = "completed";
        }
        if grace.is_none()
            && *control.borrow() == Control::Run
            && let Some(note) = worker.adapter.pause_note()
        {
            report.outcome = "completed";
            if report.text.is_empty() {
                report.text = std::mem::take(&mut report.partial);
            }
            if !report.text.is_empty() {
                report.text.push_str("\n\n");
            }
            report.text.push_str(note);
        }
        if grace.is_some() || *control.borrow() != Control::Run {
            report.outcome = "interrupted";
            if let Control::Stop(reason) = &*control.borrow() {
                report.error = json!(reason);
            }
        }
        Ok(())
    }
}
