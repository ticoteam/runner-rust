//! Goal synchronization starts with the first unsent batch after a session
//! opens. No control or user input leaves the runner during the handshake.
use super::{Adapter, Effect, Runtime, event, failure, string};
use crate::{hub::Hub, services};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const WAIT: &str = " If only external input remains, end with a line beginning \"Waiting on: \" and resume on the next event.";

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
        self.turn.goal = SyncState {
            managed: true,
            owner: Owner::from_goal(goal),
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
        let supported = matches!(self.runtime, Runtime::Codex | Runtime::Claude);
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
                self.turn.id = Some(format!("goal-control-{}", string(&attempt["id"])));
                self.finish(json!({"status":"completed"}));
                return self.drain();
            }
            if !supported {
                return self.goal_failure("This provider does not support goal controls");
            }
            self.turn.goal.owner = Owner::from_goal(current);
            self.turn.goal.held = None;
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
        let text = string(&fields["error"]);
        let managed = text.contains("is not in the allowed set")
            && (text.contains("approval_policy") || text.contains("sandbox_mode"));
        !managed && self.turn.interrupt.is_none()
    }

    /// A candidate for the continuity proposal. Staging and accepting that
    /// proposal is the only way a later attempt can inherit this receipt.
    pub fn goal_revision(&self) -> Option<String> {
        let state = &self.turn.goal;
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
            let Some(owner) = &self.turn.goal.owner else {
                return true;
            };
            let row = fields.as_object_mut().unwrap();
            row.remove("tried");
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
        }
        self.out.push(event("goal", self.thread_id(), None, fields));
        true
    }
}
