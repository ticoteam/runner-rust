//! Protocol state machines for synthetic CLIs. Callers own the child and its
//! pipes. Every input produces an ordered list, so backpressure, persistence
//! and cancellation can all be handled by the same driver.
mod acp;
mod capacity;
mod claude;
mod codex;
mod failure;
mod models;
#[path = "native_goals.rs"]
pub mod native_goals;
mod pi;
mod routing;
mod tools;

pub(crate) use claude::ClaudeStderr;
pub use claude::flags as claude_flags;
pub(crate) use codex::{CodexPark, CodexPlan, ResumeFailure};
pub use failure::{
    edge_summary, failure, is_auth_rejected, is_auth_retryable, is_capacity, is_edge_outage,
    is_limit, is_login_changed,
};
pub use models::{claude as claude_models, listed_models};
pub(crate) use pi::pi_gateway;
pub(crate) use routing::named_route;
pub use routing::{Cooldowns, choices, history};
pub use tools::{shell_fields, tool_summary};

use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, PartialEq)]
pub enum Effect {
    Write(Value),
    Event(Value),
    Close,
    Terminate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Runtime {
    Claude,
    Codex,
    Antigravity,
    Pi,
}

fn runtime(name: &str) -> Option<Runtime> {
    match name {
        "claude" | "claude-code" => Some(Runtime::Claude),
        "codex" => Some(Runtime::Codex),
        "antigravity" | "agy" => Some(Runtime::Antigravity),
        "pi" => Some(Runtime::Pi),
        _ => None,
    }
}

/// A specific harness cannot change which runtime was selected by the hub.
/// Older synthetic claims may provide only one field or a known alias.
pub(crate) fn mismatched_harness(config: &Value) -> bool {
    let requested = string(&config["runtime"]);
    let harness = string(&config["harness"]);
    !requested.is_empty()
        && !harness.is_empty()
        && requested != harness
        && (runtime(requested).is_none() || runtime(requested) != runtime(harness))
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn count(v: &Value) -> u64 {
    v.as_u64().or_else(|| string(v).parse().ok()).unwrap_or(0)
}

// Keep integer precision before truncating fractional numbers. Each
// provider chooses its own default when the requested count is absent.
fn compact_window(value: &Value) -> Option<i64> {
    let tokens = match value {
        Value::String(raw) => raw.trim().parse().ok()?,
        Value::Bool(true) => 1,
        _ => value
            .as_i64()
            .or_else(|| value.as_f64().map(|n| n as i64))?,
    };
    (tokens > 0).then_some(tokens)
}

fn iso(v: &Value) -> Value {
    v.as_i64()
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .map_or(Value::Null, |t| json!(t.to_rfc3339()))
}

/// The bot's `output_style` from its run config, or None when unset or Default.
pub fn output_style(config: &Value) -> Option<String> {
    config["output_style"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .map(str::to_owned)
}

/// The bot's `verbosity` from its run config: low, medium or high, else None.
/// Codex rejects any other `model_verbosity`, so invalid values are omitted.
pub fn verbosity(config: &Value) -> Option<String> {
    config["verbosity"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "low" | "medium" | "high"))
}

fn copy_nonempty(to: &mut Value, key: &str, from: &Value) {
    if !string(from).trim().is_empty() {
        to[key] = from.clone();
    }
}

fn event(kind: &str, thread: Option<&str>, turn: Option<&str>, mut fields: Value) -> Effect {
    fields["kind"] = json!(kind);
    fields["thread_id"] = json!(thread);
    fields["turn_id"] = json!(turn);
    Effect::Event(fields)
}

#[derive(Default)]
struct Turn {
    capacity: capacity::Retry,
    goal: native_goals::SyncState,
    context: Option<u64>,
    compacted: bool,
    maintenance: Option<codex::Compaction>,
    restore: String,
    restore_key: Option<String>,
    restored: bool,
    id: Option<String>,
    prompt: String,
    reply: String,
    active: bool,
    interrupt: Option<String>,
    codex_stop: Option<codex::Interrupt>,
    seen: HashSet<String>,
    recorded_inputs: HashSet<String>,
    steering: HashMap<u64, String>,
    accepted_steers: Vec<String>,
    error: Option<Value>,
    claude: claude::Stream,
    acp: acp::Stream,
    pi: pi::Stream,
}

pub struct Adapter {
    runtime: Runtime,
    settings: Value,
    thread: Option<String>,
    confirmed: bool,
    connected: bool,
    turn: Turn,
    codex: codex::Session,
    claude_meter: claude::Meter,
    acp_steers: bool,
    pi_thinking: Option<&'static str>,
    pi_report: pi::Report,
    mcp: crate::integrations::mcp::Launch,
    next: u64,
    pending: HashMap<u64, &'static str>,
    out: Vec<Effect>,
}

impl Adapter {
    pub(crate) fn same_claude_release(&self, current: &Value) -> bool {
        self.runtime != Runtime::Claude
            || self.settings["synthetic_integrations"]["claude_version"]
                == current["synthetic_integrations"]["claude_version"]
    }
    pub fn new(name: &str, settings: Value) -> Result<Self> {
        let Some(runtime) = runtime(name) else {
            bail!("unsupported provider");
        };
        ensure!(settings.is_object(), "expected provider settings");
        let resume = string(&settings["thread_id"]).trim();
        ensure!(
            resume.len() <= 256
                && resume
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
                && !matches!(resume, "." | "..")
                && !resume.starts_with('-'),
            "invalid provider session identifier"
        );
        let thread = if !resume.is_empty() {
            Some(resume.to_owned())
        } else if matches!(runtime, Runtime::Pi | Runtime::Claude) {
            Some(id())
        } else {
            None
        };
        Ok(Self {
            runtime,
            confirmed: !resume.is_empty(),
            thread,
            settings,
            connected: false,
            turn: Turn::default(),
            codex: codex::Session::default(),
            claude_meter: claude::Meter::default(),
            acp_steers: false,
            pi_thinking: None,
            pi_report: pi::Report::default(),
            mcp: Default::default(),
            pending: HashMap::new(),
            next: 0,
            out: Vec::new(),
        })
    }

    pub fn configure_mcp(
        &mut self,
        runtime: &str,
        lease: &crate::integrations::Lease,
        home: &std::path::Path,
        cmd: &mut tokio::process::Command,
    ) -> Result<()> {
        ensure!(
            Some(self.runtime) == self::runtime(runtime),
            "mismatched provider"
        );
        self.mcp =
            crate::integrations::mcp::Launch::prepare(runtime, &self.settings, lease, home, cmd)?;
        if self.runtime == Runtime::Claude {
            self.claude_environment(cmd);
        }
        Ok(())
    }

    pub fn thread_id(&self) -> Option<&str> {
        self.thread.as_deref()
    }

    pub fn turn_id(&self) -> Option<&str> {
        self.turn.id.as_deref()
    }

    pub(crate) fn refresh_after_compaction(&mut self, restore: String) {
        self.turn.restore = restore;
    }

    pub(crate) fn prompt_context(&mut self) -> (u64, bool) {
        if self.runtime == Runtime::Pi && !self.active() {
            return (
                self.take_pi_context().unwrap_or_default(),
                self.take_pi_compaction(),
            );
        }
        (self.turn.context.unwrap_or_default(), self.turn.compacted)
    }

    pub(crate) fn restored(&self) -> bool {
        self.turn.restored
    }

    fn compacted(&mut self) {
        self.turn.compacted = true;
        if self.turn.interrupt.is_some() || self.turn.restore.trim().is_empty() {
            return;
        }
        let text = format!(
            "Context was compacted. Restore these standing instructions for this turn.\n{}",
            self.turn.restore
        );
        let before = self.out.len();
        match self.runtime {
            Runtime::Pi => self.pi_steer(&text),
            Runtime::Claude => self.claude_input(&text, false),
            _ => (),
        }
        if self.out.len() > before
            && let Some(Effect::Write(frame)) = self.out.last()
        {
            self.turn.restore_key = frame["id"]
                .as_str()
                .or_else(|| frame["uuid"].as_str())
                .map(str::to_owned);
        }
    }

    pub(crate) fn opening(&self) -> bool {
        matches!(self.runtime, Runtime::Codex | Runtime::Antigravity) && !self.connected
            || self.codex_setting_roots()
    }

    pub fn active(&self) -> bool {
        self.turn.active
    }

    /// Pi uses the longer warm pool interval, even with the shared keeper.
    pub fn idle_limit(&self) -> std::time::Duration {
        if self.runtime == Runtime::Pi {
            std::time::Duration::from_secs(900)
        } else {
            crate::lifecycle::IDLE
        }
    }

    pub fn phase(&self) -> crate::lifecycle::Phase {
        use crate::lifecycle::Phase;
        if !self.active() {
            Phase::Ended
        } else if self.turn.interrupt.is_some() {
            Phase::Interrupted
        } else {
            Phase::Running
        }
    }

    pub fn confirmed(&self) -> bool {
        self.confirmed
    }

    pub fn args(&self) -> Vec<String> {
        match self.runtime {
            Runtime::Codex => ["app-server", "-c", "thread_unload_delay_secs=0"]
                .map(str::to_owned)
                .to_vec(),
            Runtime::Claude => self.claude_args(),
            Runtime::Antigravity => [
                "acp",
                "--gemini-dir",
                self.setting("home", "."),
                "--app-data-dir",
                "antigravity-cli",
            ]
            .map(str::to_owned)
            .to_vec(),
            Runtime::Pi => self.pi_args(),
        }
    }

    fn setting<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.settings[key]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(default)
    }

    pub(crate) fn effective_effort(settings: &Value) -> &str {
        ["reasoning_effort", "effort"]
            .into_iter()
            .filter_map(|key| settings[key].as_str())
            .map(str::trim)
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    }

    fn effort(&self) -> &str {
        Self::effective_effort(&self.settings)
    }

    fn emit(&mut self, kind: &str, fields: Value) {
        self.out.push(event(
            kind,
            self.thread.as_deref(),
            self.turn.id.as_deref(),
            fields,
        ));
    }

    fn write(&mut self, msg: Value) {
        self.out.push(Effect::Write(msg));
    }

    fn request(&mut self, method: &'static str, params: Value) {
        self.next += 1;
        self.pending.insert(self.next, method);
        self.write(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}));
    }

    fn drain(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.out)
    }

    /// Start a turn. Repeated calls on the same connected adapter reuse its
    /// process. After exit a newly spawned child resumes the saved session.
    pub fn begin(&mut self, prompt: &str) -> Vec<Effect> {
        self.begin_turn(prompt, None)
    }

    /// Shorten a saved transcript before the user's prompt. Codex has
    /// separate signals for accepting this request and finishing it.
    pub(crate) fn begin_compaction(&mut self) -> Vec<Effect> {
        let maintenance = (self.runtime == Runtime::Codex).then_some(codex::Compaction::Opening);
        self.begin_turn("/compact", maintenance)
    }

    fn begin_turn(&mut self, prompt: &str, maintenance: Option<codex::Compaction>) -> Vec<Effect> {
        if self.active() {
            self.emit(
                "error",
                json!({"error":"provider already has an active turn","limit":false}),
            );
            return self.drain();
        }
        self.pending.clear();
        self.turn = Turn {
            prompt: prompt.to_owned(),
            maintenance,
            active: true,
            id: (self.runtime != Runtime::Codex).then(id),
            ..Default::default()
        };
        match self.runtime {
            Runtime::Claude => self.claude_begin(prompt),
            Runtime::Codex => self.codex_begin(),
            Runtime::Antigravity => self.acp_begin(),
            Runtime::Pi => self.pi_begin(prompt),
        }
        self.drain()
    }

    pub fn receive(&mut self, frame: Value) -> Vec<Effect> {
        if self.runtime == Runtime::Pi && !self.active() && frame["type"] == "extension_ui_request"
        {
            self.pi_receive(&frame);
            return self.drain();
        }
        if !frame.is_object() || (!self.active() && self.runtime != Runtime::Codex) {
            return vec![];
        }
        if let Some(key) = self.turn.restore_key.as_deref() {
            let accepted = match self.runtime {
                Runtime::Pi => {
                    frame["type"] == "response"
                        && frame["command"] == "steer"
                        && frame["success"] == true
                        && frame["id"] == key
                }
                Runtime::Claude => {
                    frame["type"] == "user"
                        && frame["parent_tool_use_id"].is_null()
                        && frame["uuid"] == key
                }
                _ => false,
            };
            if accepted {
                self.turn.restored = true;
                self.turn.restore_key = None;
            }
        }
        match self.runtime {
            Runtime::Codex => self.codex_receive(&frame),
            Runtime::Antigravity => self.acp_receive(&frame),
            Runtime::Claude => self.claude_receive(&frame),
            Runtime::Pi => self.pi_receive(&frame),
        }
        self.drain()
    }

    /// Invalid stdout is diagnostic text only. Never interpret it as a reply.
    pub fn line(&mut self, line: &str) -> Vec<Effect> {
        match serde_json::from_str(line) {
            Ok(frame) => self.receive(frame),
            Err(_) => {
                if self.runtime == Runtime::Antigravity && self.active() {
                    self.acp_banner(line);
                    return self.drain();
                }
                vec![]
            }
        }
    }

    /// Empty means that no input was written and the caller can queue a turn.
    pub fn steer(&mut self, text: &str) -> Vec<Effect> {
        self.steer_message(&id(), text)
    }

    pub(crate) fn needs_input_record(&self) -> bool {
        matches!(self.runtime, Runtime::Codex | Runtime::Pi)
    }

    pub(crate) fn steer_pending(&self) -> bool {
        match self.runtime {
            Runtime::Codex => !self.turn.steering.is_empty(),
            Runtime::Pi => self.pi_steer_pending(),
            _ => false,
        }
    }

    pub(crate) fn prompt_accepted(&self) -> bool {
        match self.runtime {
            Runtime::Pi => self.pi_prompt_accepted(),
            _ => self.active() && self.turn_id().is_some(),
        }
    }

    pub(crate) fn accepted_steers(&mut self) -> Vec<String> {
        std::mem::take(&mut self.turn.accepted_steers)
    }

    pub(crate) fn input_recorded(&self, message: &str) -> bool {
        self.turn.recorded_inputs.contains(message)
    }

    pub(crate) fn steer_message(&mut self, message: &str, text: &str) -> Vec<Effect> {
        if !self.active() || self.turn.interrupt.is_some() || text.trim().is_empty() {
            return vec![];
        }
        match self.runtime {
            Runtime::Codex if self.turn.id.is_some() => {
                self.request("turn/steer", json!({
                    "threadId":self.thread,"expectedTurnId":self.turn.id,"clientUserMessageId":message,
                    "input":[{"type":"text","text":text}]
                }));
                self.turn.steering.insert(self.next, message.to_owned());
            }
            Runtime::Claude => self.claude_input(text, true),
            Runtime::Antigravity if self.connected && self.acp_steers && !self.acp_holding() => {
                self.acp_prompt(text)
            }
            Runtime::Pi => self.pi_steer_message(message, text),
            _ => {}
        }
        self.drain()
    }

    pub(crate) fn interrupting(&self) -> bool {
        self.turn.interrupt.is_some()
    }

    pub fn interrupt(&mut self) -> Vec<Effect> {
        if !self.active() || self.turn.interrupt.is_some() {
            return vec![];
        }
        self.turn.interrupt = Some(id());
        match self.runtime {
            Runtime::Claude => self.write(
                json!({"type":"control_request","request_id":self.turn.interrupt,
                "request":{"subtype":"interrupt","cancel_queued":true}}),
            ),
            Runtime::Codex if self.turn.id.is_some() => {
                self.request(
                    "turn/interrupt",
                    json!({"threadId":self.thread,"turnId":self.turn.id}),
                );
                self.turn.codex_stop = Some(codex::Interrupt::Requested(self.next));
            }
            Runtime::Antigravity if self.connected => {
                self.write(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.thread}}));
                if self.acp_holding() {
                    self.acp_finish_hold(true);
                }
            }
            Runtime::Pi => self.pi_interrupt(),
            _ => return self.shutdown(),
        }
        self.drain()
    }

    /// Called once the driver's interrupt grace expires, or during teardown.
    pub fn shutdown(&mut self) -> Vec<Effect> {
        if self.turn.capacity == capacity::Retry::Eligible {
            self.turn.capacity = capacity::Retry::None;
        }
        self.out.push(Effect::Close);
        if self.runtime != Runtime::Claude || self.turn.interrupt.is_some() && self.active() {
            self.out.push(Effect::Terminate);
        }
        self.drain()
    }

    pub fn exit(&mut self, code: i32, stderr: &str) -> Vec<Effect> {
        let mut evidence = ClaudeStderr::default();
        if self.runtime == Runtime::Claude {
            evidence.push(stderr.as_bytes());
        }
        self.exit_with_evidence(code, stderr, evidence)
    }

    pub(crate) fn exit_with_evidence(
        &mut self,
        code: i32,
        stderr: &str,
        evidence: ClaudeStderr,
    ) -> Vec<Effect> {
        self.connected = false;
        self.pending.clear();
        self.next = 0;
        if self.active() {
            if self.acp_holding() {
                if code == 0 && self.turn.interrupt.is_none() {
                    // A clean EOF after end_turn leaves no process to wait on.
                    self.acp_finish_hold(false);
                } else {
                    self.acp_emit_spend();
                }
            }
            if self.runtime == Runtime::Claude {
                self.claude_exit(code, evidence);
            } else if self.runtime == Runtime::Pi {
                self.pi_exit(code);
            }
            if self.active() && self.turn.interrupt.is_some() {
                self.finish(json!({"status":"interrupted"}));
            } else if self.active() && self.runtime == Runtime::Antigravity {
                self.fail(self.acp_exit(code, stderr));
            } else if self.active() {
                let detail = stderr.trim();
                let mut reason = format!("Process exited (exit code {code})");
                if !detail.is_empty() {
                    reason.push_str(": ");
                    reason.extend(detail.chars().take(1000));
                }
                let mut error = failure(&reason);
                error["exit_code"] = json!(code);
                error["process_exit"] = json!(true);
                self.fail(error);
            }
        }
        self.drain()
    }

    fn fail(&mut self, fields: Value) {
        self.terminal("turn_failed", fields);
    }

    fn finish(&mut self, fields: Value) {
        self.terminal("turn_completed", fields);
    }

    fn terminal(&mut self, kind: &str, fields: Value) {
        if self.turn.active {
            if self.runtime == Runtime::Pi {
                self.pi_report.record(&self.turn);
            } else if self.runtime == Runtime::Antigravity {
                self.acp_settle();
            }
            self.turn.active = false;
            self.emit(kind, fields);
            if self.runtime != Runtime::Codex {
                self.emit("status", json!({"state":"idle"}));
            }
        }
    }

    fn answer(&mut self) {
        if !self.turn.reply.trim().is_empty() {
            self.emit("message", json!({"text":self.turn.reply,"final":true}));
        }
    }
}
