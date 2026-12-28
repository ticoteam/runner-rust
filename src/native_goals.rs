//! Goal synchronization starts with the first unsent batch after a session
//! opens. No control or user input leaves the runner during the handshake.
use super::{Adapter, Effect, Runtime, event, failure, string};
use crate::{
    delivery::LeaseLost,
    hub::{Hub, Refusal},
    services,
};
use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, sleep_until};

const WAIT: &str = " If only external input remains, end with a line beginning \"Waiting on: \" and resume on the next event.";
const BETWEEN_TURNS: Duration = Duration::from_secs(2);
const PAUSE_WAIT: Duration = Duration::from_secs(30);
const CONTROL_WAIT: Duration = Duration::from_secs(2);

// Keep the request alive across select! iterations. A busy provider may
// otherwise cancel the same GET repeatedly before a response arrives.
pub struct GoalMonitor {
    hub: Hub,
    path: String,
    request: Option<Pin<Box<dyn Future<Output = Result<Value>> + Send>>>,
}

impl GoalMonitor {
    pub async fn next(&mut self) -> Result<Value> {
        // Retry timing belongs to the same scheduler as the subsequent
        // inputs read. A failed GET closes the entire step.
        let request = self.request.get_or_insert_with(|| {
            let hub = self.hub.clone();
            let path = self.path.clone();
            Box::pin(async move { hub.get(&path).await })
        });
        let result = request.await;
        self.request = None;
        match result {
            Err(error) if error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) => {
                Err(LeaseLost.into())
            }
            other => other,
        }
    }
}

#[derive(Default)]
struct Progress {
    count: u32,
    last: String,
}

/// One registry per engine. Keys are the same opaque session bindings used
/// by the keeper. The last paragraph is retained only until a reset.
#[derive(Clone, Default)]
pub struct GoalCounts(Arc<Mutex<HashMap<String, Progress>>>);

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Open,
    Between(Instant),
    Interrupting(Instant),
    Clearing(Instant),
    Controlled(Instant),
    Yielding,
    Done,
}

impl Phase {
    fn deadline(self) -> Option<Instant> {
        match self {
            Self::Open | Self::Yielding | Self::Done => None,
            Self::Between(at)
            | Self::Interrupting(at)
            | Self::Clearing(at)
            | Self::Controlled(at) => Some(at),
        }
    }
}

pub fn native_objective(objective: &str) -> String {
    let text = objective.trim_end();
    if text.chars().count() + WAIT.chars().count() <= 4000 {
        format!("{text}{WAIT}")
    } else {
        objective.to_owned()
    }
}

struct Owner {
    id: String,
    revision: Value,
}

impl Owner {
    fn from_goal(goal: &Value) -> Option<Self> {
        let id = goal["id"].as_str()?;
        (!id.trim().is_empty()).then(|| Self {
            id: id.into(),
            revision: goal["updated_at"].clone(),
        })
    }

    fn receipt(&self, thread: &str) -> String {
        let input = json!([thread, self.id, self.revision]);
        format!("{:x}", Sha256::digest(input.to_string().as_bytes()))
    }
}

#[derive(Default)]
pub(super) struct SyncState {
    managed: bool,
    owner: Option<Owner>,
    // Only a task start may fall back to the ordinary prompt after a refusal.
    task_start: bool,
    held: Option<String>,
    seen: HashSet<String>,
    running: bool,
    phase: Phase,
    counter: Option<(GoalCounts, String)>,
    paused: Option<String>,
}

impl SyncState {
    fn continued(&mut self, cap: u32, reason: &str) {
        if !self.running || self.paused.is_some() {
            return;
        }
        let (counts, key) = self.counter.get_or_insert_with(Default::default);
        let mut counts = counts.0.lock().unwrap();
        let progress = counts.entry(key.clone()).or_default();
        progress.count += 1;
        if !reason.trim().is_empty() {
            let short = reason.split_whitespace().collect::<Vec<_>>().join(" ");
            progress.last = short.chars().take(300).collect();
            if progress.last.len() < short.len() {
                progress.last.pop();
                progress.last.push('…');
            }
        }
        if progress.count >= cap {
            let mut note = format!(
                "Goal paused after {} tries without progress",
                progress.count
            );
            if !progress.last.is_empty() {
                note.push_str(": ");
                note.push_str(&progress.last);
            }
            counts.remove(key);
            self.paused = Some(note);
        }
    }
}

enum Action {
    Task(String),
    Activate(String),
    Pause,
    Clear,
}

fn objective(goal: &Value, fallback: &Value) -> Option<String> {
    goal.as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| fallback.as_str().filter(|s| !s.trim().is_empty()))
        .map(native_objective)
}

impl Adapter {
    /// Run after admission with the held output of begin (or the last
    /// handshake response). A superseded control settles without a write.
    pub async fn sync_goal(
        &mut self,
        hub: &Hub,
        attempt: &Value,
        held: Option<&str>,
        mut batch: Vec<Effect>,
    ) -> Vec<Effect> {
        let refs = &attempt["message"]["refs"];
        let goal = &attempt["chat_goal"];
        let supported = matches!(self.runtime, Runtime::Codex | Runtime::Claude);
        self.turn.goal = SyncState {
            managed: true,
            owner: Owner::from_goal(goal),
            running: supported && goal["status"] == "active",
            held: held.map(str::to_owned),
            ..Default::default()
        };
        let action = string(&refs["goal_action"]);
        if !refs["goal_action"].is_null()
            && !refs["goal_action"].is_string()
            && refs["goal_action"] != false
        {
            return self.goal_failure("Invalid goal action");
        }
        let request = if !action.is_empty() {
            let path = format!("attempts/{}/goal", string(&attempt["id"]));
            let Ok(latest) = hub.get(&path).await else {
                return self.goal_failure("Could not check the current goal");
            };
            let current = &latest["goal"];
            if current["id"] != refs["goal_id"]
                || current["updated_at"] != refs["goal_revision"]
                || refs["goal_revision"].is_null()
                || Owner::from_goal(current).is_none()
            {
                self.pending.clear();
                self.turn.goal.owner = None;
                self.turn.goal.running = false;
                self.turn.id = Some(format!("goal-control-{}", string(&attempt["id"])));
                self.finish(json!({"status":"completed"}));
                return self.drain();
            }
            if !supported {
                return self.goal_failure("This provider does not support goal controls");
            }
            self.turn.goal.owner = Owner::from_goal(current);
            self.turn.goal.held = None;
            self.turn.goal.running = !matches!(action, "pause" | "clear");
            match action {
                "pause" => Action::Pause,
                "clear" => Action::Clear,
                _ => {
                    let Some(text) = objective(&refs["goal_objective"], &current["objective"])
                    else {
                        return self.goal_failure("Missing goal objective");
                    };
                    Action::Activate(text)
                }
            }
        } else {
            let task = &attempt["task"]["goal"];
            let command = &refs["command"];
            if !supported
                || !(command.is_null() || command == "" || command == false)
                || matches!(
                    self.turn.prompt.split_whitespace().next(),
                    Some("/compact" | "/review" | "/goal")
                )
                || goal["status"] != "active"
                || goal["id"] != task["goal_id"]
            {
                return batch;
            }
            let Some(owner) = &self.turn.goal.owner else {
                return batch;
            };
            let token = owner.receipt(self.thread_id().unwrap_or_default());
            if held == Some(token.as_str()) {
                return batch;
            }
            let Some(text) = objective(&goal["objective"], &task["objective"]) else {
                return batch;
            };
            self.turn.goal.task_start = true;
            Action::Task(text)
        };

        // Keep the prepared id. For a warm Claude session it is also the
        // echo fence against late results from the previous turn.
        let Some(Effect::Write(frame)) = batch.last_mut() else {
            return self.goal_failure("Missing prepared provider input");
        };
        match self.runtime {
            Runtime::Codex => {
                let Some(method) = frame["id"]
                    .as_u64()
                    .and_then(|id| self.pending.get_mut(&id))
                else {
                    return self.goal_failure("Missing prepared provider request");
                };
                let mut params = json!({"threadId":self.thread});
                *method = "thread/goal/set";
                match request {
                    Action::Pause => {
                        self.turn.prompt = "/goal pause".into();
                        params["status"] = json!("paused");
                    }
                    Action::Clear => {
                        self.turn.prompt = "/goal clear".into();
                        *method = "thread/goal/clear";
                    }
                    Action::Activate(text) => {
                        self.turn.prompt = format!("/goal {text}");
                        params["objective"] = json!(text);
                        params["status"] = json!("active");
                    }
                    Action::Task(text) => {
                        params["objective"] = json!(text);
                        params["status"] = json!("active");
                    }
                }
                frame["method"] = json!(*method);
                frame["params"] = params;
            }
            Runtime::Claude => {
                let command = match request {
                    Action::Pause | Action::Clear => "/goal clear".to_owned(),
                    Action::Activate(text) | Action::Task(text) => format!("/goal {text}"),
                };
                frame["message"]["content"][0]["text"] = json!(command);
                if self.turn.goal.task_start {
                    // Keep the first frame as the echo fence. The task is ordinary input.
                    batch.push(Effect::Write(Self::claude_message(&self.turn.prompt)));
                }
            }
            _ => unreachable!(),
        }
        batch
    }

    fn goal_failure(&mut self, message: &str) -> Vec<Effect> {
        self.pending.clear();
        self.fail(failure(message));
        self.drain()
    }

    pub(super) fn goal_fallback(&mut self, fields: &Value) -> bool {
        if !self.turn.goal.task_start {
            return false;
        }
        self.turn.goal.task_start = false;
        self.turn.goal.running = false;
        let text = string(&fields["error"]);
        let managed = text.contains("is not in the allowed set")
            && (text.contains("approval_policy") || text.contains("sandbox_mode"));
        !managed && self.turn.interrupt.is_none()
    }

    /// A candidate for the continuity proposal. Staging and accepting that
    /// proposal is the only way a later attempt can inherit this receipt.
    pub fn goal_revision(&self) -> Option<String> {
        let state = &self.turn.goal;
        if self.goal_controlled() {
            return state.held.clone();
        }
        if state.paused.is_some() {
            return None;
        }
        if state.task_start {
            if !self.confirmed || self.active() {
                return None;
            }
            return Some(state.owner.as_ref()?.receipt(self.thread_id()?));
        }
        state.held.clone()
    }

    /// A carried input starts another provider turn in the same attempt.
    /// Keep the goal owner without repeating its control or task start.
    pub fn begin_followup(&mut self, prompt: &str) -> Vec<Effect> {
        let goal = std::mem::take(&mut self.turn.goal);
        let batch = self.begin(prompt);
        self.turn.goal = goal;
        batch
    }

    pub fn track_goal(&mut self, counts: &GoalCounts, key: &str, message: &Value) {
        self.turn.goal.counter = Some((counts.clone(), key.to_owned()));
        self.goal_person(message);
    }

    pub fn goal_person(&mut self, message: &Value) {
        if string(&message["from_actor"]).starts_with("human:")
            && let Some((counts, key)) = &self.turn.goal.counter
        {
            counts.0.lock().unwrap().remove(key);
        }
    }

    pub fn goal_monitor(&self, hub: &Hub, id: &str) -> GoalMonitor {
        GoalMonitor {
            hub: hub.clone(),
            path: format!("attempts/{id}/goal"),
            request: None,
        }
    }

    pub fn goal_running(&self) -> bool {
        let goal = &self.turn.goal;
        goal.running && goal.owner.is_some() && self.turn.interrupt.is_none()
    }

    pub fn goal_controlled(&self) -> bool {
        matches!(self.turn.goal.phase, Phase::Controlled(_))
    }

    /// Freeze the active Codex goal before interrupting a resumable turn.
    /// The provider can echo a pause while it handles the interrupt. That
    /// echo must not supersede the goal owned by the next attempt.
    pub(crate) fn prepare_goal_drain(&mut self) -> Option<String> {
        if self.runtime != Runtime::Codex || !self.goal_running() || self.pause_note().is_some() {
            return None;
        }
        let goal = &mut self.turn.goal;
        let between = matches!(goal.phase, Phase::Between(_));
        goal.phase = Phase::Yielding;
        goal.running = false;
        if !self.confirmed
            || (!between && self.turn.id.is_none())
            || self
                .pending
                .values()
                .any(|method| *method == "thread/goal/set")
        {
            return None;
        }
        let receipt = goal.owner.as_ref()?.receipt(self.thread.as_deref()?);
        (goal.task_start || goal.held.as_ref() == Some(&receipt)).then_some(receipt)
    }

    pub fn pause_note(&self) -> Option<&str> {
        self.turn.goal.paused.as_deref()
    }

    /// Only a successful hub read can establish supersession. Recheck the
    /// local state in case a terminal provider judgment won the race.
    pub fn check_goal(&mut self, latest: &Value) -> Vec<Effect> {
        let current = &latest["goal"];
        if !self.goal_running()
            || self.turn.goal.owner.as_ref().is_some_and(|owner| {
                current["id"] == owner.id && current["updated_at"] == owner.revision
            })
        {
            return Vec::new();
        }
        self.turn.goal.running = false;
        self.turn.goal.phase = Phase::Controlled(Instant::now() + CONTROL_WAIT);
        self.interrupt()
    }

    pub fn goal_timer(&self) -> impl Future<Output = ()> + use<> {
        let deadline = self.turn.goal.phase.deadline();
        async move {
            match deadline {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        }
    }

    /// Only a fresh app-server start *after* the old turn ended counts.
    /// No additional user prompt or turn/start request is generated.
    pub(super) fn goal_started(&mut self) {
        if self.turn_id().is_some_and(|id| !id.is_empty())
            && matches!(self.turn.goal.phase, Phase::Between(_))
        {
            self.turn.goal.phase = Phase::Open;
            self.turn.seen.clear();
            let reply = std::mem::take(&mut self.turn.reply);
            let paragraph = reply.trim().rsplit("\n\n").next().unwrap_or_default();
            self.turn.goal.continued(100, paragraph);
        }
    }

    /// The driver calls this only while it owns the lease and has no stop
    /// signal. In particular, reaching a cap while draining cannot issue
    /// another provider command.
    pub fn advance_goal(&mut self, completed: bool) -> Option<Vec<Effect>> {
        let now = Instant::now();
        match self.turn.goal.phase {
            Phase::Open if self.pause_note().is_some() => {
                let goal = &mut self.turn.goal;
                goal.running = false;
                goal.phase = Phase::Interrupting(now + PAUSE_WAIT);
                let owner = goal.owner.as_ref()?;
                let fields = json!({"goal_id":owner.id,"revision":owner.revision,
                    "status":"paused","note":goal.paused});
                self.out.push(event("goal", self.thread_id(), None, fields));
                return Some(self.interrupt());
            }
            Phase::Open
                if completed
                    && !self.active()
                    && self.runtime == Runtime::Codex
                    && self.goal_running() =>
            {
                self.turn.active = true;
                self.turn.id = None;
                self.pending.clear();
                self.turn.goal.phase = Phase::Between(now + BETWEEN_TURNS);
            }
            Phase::Between(until) if !self.goal_running() || now >= until => {
                self.turn.goal.phase = Phase::Done;
                self.turn.goal.running = false;
                self.turn.active = false;
            }
            Phase::Interrupting(until) if !self.active() || now >= until => {
                if !self.connected {
                    self.turn.goal.phase = Phase::Done;
                    return None;
                }
                // A late completion from the interrupted turn must not end
                // the separate pause request.
                if self.runtime == Runtime::Codex
                    && let Some(id) = self.turn.id.take()
                {
                    self.codex.ended.insert(id);
                }
                self.turn.active = false;
                self.turn.goal.phase = Phase::Clearing(now + PAUSE_WAIT);
                self.turn.goal.task_start = false;
                let prompt = if self.runtime == Runtime::Claude {
                    "/goal clear"
                } else {
                    "/goal pause"
                };
                return Some(self.begin_followup(prompt));
            }
            Phase::Clearing(until) | Phase::Controlled(until) if self.active() && now >= until => {
                self.turn.active = false;
                self.pending.clear();
                return Some(vec![Effect::Close, Effect::Terminate]);
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    /// Called inside each provider's existing thread and echo fences.
    pub(super) fn goal_event(&mut self, frame: &Value) -> bool {
        let mut fields = match self.runtime {
            Runtime::Claude => {
                if !frame["parent_tool_use_id"].is_null()
                    || frame["isSidechain"] == true
                    || (frame["attachment"]["type"] != "goal_status"
                        && frame["type"] != "goal_status")
                {
                    return false;
                }
                let Some(fields) = services::goal_event(frame) else {
                    return true;
                };
                if let Some(id) = frame["uuid"].as_str().filter(|s| !s.is_empty())
                    && !self.turn.goal.seen.insert(id.into())
                {
                    return true;
                }
                fields
            }
            Runtime::Codex => match string(&frame["method"]) {
                "thread/goal/cleared" => json!({"status":"cleared","note":""}),
                "thread/goal/updated" => {
                    let goal = &frame["params"]["goal"];
                    let Some(mut fields) = services::goal_event(goal) else {
                        return true;
                    };
                    if !matches!(
                        string(&fields["status"]),
                        "active" | "paused" | "met" | "stopped"
                    ) {
                        return true;
                    }
                    let note = string(&goal["note"]);
                    fields["note"] = if note.is_empty() && fields["status"] == "stopped" {
                        goal["status"].clone()
                    } else {
                        json!(note)
                    };
                    fields
                }
                _ => return false,
            },
            _ => return false,
        };
        if self.turn.goal.managed {
            if self.goal_controlled()
                || self.pause_note().is_some()
                || matches!(self.turn.goal.phase, Phase::Yielding)
            {
                return true;
            }
            let Some(owner) = &self.turn.goal.owner else {
                return true;
            };
            let row = fields.as_object_mut().unwrap();
            let tried = row.remove("tried") == Some(Value::Bool(true));
            row.remove("record");
            fields["goal_id"] = json!(owner.id);
            fields["revision"] = owner.revision.clone();
            if let Some(text) = fields["objective"]
                .as_str()
                .and_then(|s| s.strip_suffix(WAIT))
            {
                fields["objective"] = json!(text);
            }
            if matches!(string(&fields["status"]), "met" | "paused")
                && let Some(reason) =
                    services::waiting_on(&[&self.turn.reply, string(&fields["note"])])
            {
                fields["status"] = json!("paused");
                fields["note"] = json!(reason);
            }
            self.turn.goal.running = fields["status"] == "active";
            if tried {
                self.turn.goal.continued(30, string(&fields["note"]));
            }
        }
        self.out.push(event("goal", self.thread_id(), None, fields));
        true
    }
}

#[cfg(test)]
mod drain_tests {
    use super::*;

    #[tokio::test]
    async fn only_an_established_running_goal_survives_a_drain() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let attempt = json!({"task":{"goal":{"goal_id":"g"}},
            "chat_goal":{"id":"g","updated_at":"one","status":"active","objective":"Report"}});
        for cut in ["pending", "refused", "waiting", "between", "met"] {
            let mut adapter = Adapter::new("codex", json!({"thread_id":"thread"}))?;
            adapter.connected = true;
            let batch = adapter.begin("Draft the report");
            let batch = adapter.sync_goal(&hub, &attempt, None, batch).await;
            let Some(Effect::Write(set)) = batch.last() else {
                panic!("missing native set")
            };
            assert_eq!(set["method"], "thread/goal/set");
            if cut == "pending" {
                // Even a stray start on a known thread cannot acknowledge a set.
                adapter.receive(json!({"method":"turn/started",
                    "params":{"threadId":"thread","turn":{"id":"stray"}}}));
                assert!(adapter.prepare_goal_drain().is_none());
                continue;
            }
            let response = if cut == "refused" {
                json!({"id":set["id"],"error":{"message":"Method not found"}})
            } else {
                json!({"id":set["id"],"result":{}})
            };
            let start = adapter.receive(response);
            let Some(Effect::Write(request)) = start.last() else {
                panic!("missing task start")
            };
            assert_eq!(request["method"], "turn/start");
            if cut == "waiting" {
                assert!(adapter.prepare_goal_drain().is_none());
                continue;
            }
            adapter.receive(json!({"id":request["id"],"result":{"turn":{"id":"a"}}}));
            adapter.receive(json!({"method":"turn/started",
                "params":{"threadId":"thread","turn":{"id":"a"}}}));
            if cut == "met" {
                adapter.receive(json!({"method":"thread/goal/updated",
                    "params":{"threadId":"thread","goal":{"status":"complete"}}}));
            }
            if cut == "between" {
                adapter.receive(json!({"method":"turn/completed",
                    "params":{"threadId":"thread","turn":{"id":"a","status":"completed"}}}));
                let receipt = adapter.goal_revision().unwrap();
                assert!(adapter.advance_goal(true).is_some());
                assert!(adapter.turn_id().is_none());
                assert_eq!(adapter.prepare_goal_drain(), Some(receipt));
                assert!(!adapter.goal_running());
                assert!(adapter.prepare_goal_drain().is_none());
            } else {
                assert!(adapter.prepare_goal_drain().is_none(), "{cut}");
            }
        }
        Ok(())
    }
}
