//! One timer per turn. While a prompt is outstanding, lack of activity
//! can fail the turn. After end_turn a timer can only finish it normally.
use super::*;
use tokio::time::{Duration, Instant};

mod children;

const SILENCE: Duration = Duration::from_secs(15 * 60);
const COMMAND_WAIT: Duration = Duration::from_secs(30 * 60);
const REPLY_WAIT: Duration = Duration::from_secs(120);
const SETTLE: Duration = Duration::from_secs(10);

#[derive(PartialEq)]
enum Reply {
    Waiting,
    Speaking,
    Finished,
}

#[derive(PartialEq)]
enum Job {
    Command,
    Schedule,
}

#[derive(Default)]
pub(super) struct Watch {
    first_prompt: Option<u64>,
    heard: Option<Instant>,
    accelerated: bool,
    running: HashSet<Value>,
    launches: HashSet<Value>,
    jobs: HashMap<String, Job>,
    active_children: HashSet<Value>,
    hold: Option<Reply>,
}

impl Watch {
    pub(super) fn start(&mut self, request: u64) {
        // A steer is another outbound request, not progress from agy.
        if self.heard.is_none() {
            self.first_prompt = Some(request);
            self.heard = Some(Instant::now());
        }
    }

    pub(super) fn heard(&mut self) {
        if self.heard.is_some() {
            self.heard = Some(Instant::now());
        }
    }

    pub(super) fn accelerate_fixture(&mut self) {
        self.accelerated = true;
        self.heard();
    }

    fn deadline(&self) -> Option<Instant> {
        let last = self.heard?;
        if let Some(reply) = &self.hold {
            if !self.active_children.is_empty() || self.jobs.values().any(|j| *j == Job::Schedule) {
                return None;
            }
            return Some(
                last + if !self.jobs.is_empty() {
                    COMMAND_WAIT
                } else if *reply == Reply::Speaking {
                    REPLY_WAIT
                } else {
                    SETTLE
                },
            );
        }
        if !self.running.is_empty() || !self.launches.is_empty() {
            return None;
        }
        let wait = if self.accelerated {
            Duration::from_millis(200)
        } else {
            SILENCE
        };
        Some(last + wait)
    }

    pub(super) fn begin_hold(&mut self) -> bool {
        if self.jobs.is_empty() && self.active_children.is_empty() {
            return false;
        }
        self.hold = Some(Reply::Waiting);
        self.heard();
        true
    }

    pub(super) fn reply_finished(&self) -> bool {
        self.hold == Some(Reply::Finished)
            && self.jobs.is_empty()
            && self.active_children.is_empty()
    }

    pub(super) fn observe(&mut self, update: &Value) {
        let kind = string(&update["sessionUpdate"]);
        let tool = matches!(kind, "tool_call" | "tool_call_update");
        let ended = tool && self.tool(update);
        let speaking =
            tool || matches!(kind, "agent_message_chunk" | "agent_thought_chunk" | "plan");
        if let Some(reply) = &mut self.hold {
            if ended {
                if *reply == Reply::Finished {
                    *reply = Reply::Waiting;
                }
            } else if speaking {
                *reply = Reply::Speaking;
            } else if kind == "usage_update" && *reply == Reply::Speaking {
                *reply = Reply::Finished;
            }
            self.heard();
        } else if speaking
            || matches!(
                kind,
                "agent_message"
                    | "agent_thought"
                    | "tool_call_content_chunk"
                    | "terminal_output_chunk"
                    | "terminal_update"
                    | "plan_update"
                    | "plan_removed"
                    | "compaction_update"
                    | "compaction_summary_chunk"
            )
        {
            self.heard();
        }
    }

    // The call itself and the child it created have different lifetimes.
    // A status-only completion can end the former without ending the latter.
    fn tool(&mut self, update: &Value) -> bool {
        let id = &update["toolCallId"];
        let status = update["status"].as_str();
        if status == Some("failed") {
            self.launches.remove(id);
            self.active_children.remove(id);
        } else if child_launch(update) {
            self.launches.insert(id.clone());
        }
        if matches!(status, Some("completed" | "failed")) {
            self.running.remove(id);
            return id
                .as_str()
                .is_some_and(|key| self.jobs.remove(key).is_some());
        }
        let pending = match status {
            Some("in_progress" | "pending") => true,
            None => update["sessionUpdate"] == "tool_call",
            _ => false,
        };
        if pending && !id.is_null() {
            self.running.insert(id.clone());
        }
        if let Some(key) = id.as_str() {
            if matches!(
                string(&update["title"]),
                "Run schedule" | "Running schedule"
            ) {
                self.jobs.insert(key.to_owned(), Job::Schedule);
            } else if update["kind"] == "execute" && update["rawInput"]["IsDaemon"] != true {
                self.jobs.insert(key.to_owned(), Job::Command);
            }
        }
        false
    }
}

fn child_launch(update: &Value) -> bool {
    if update["_meta"]["is_mcp_tool_call"] == true
        || update["kind"].as_str().is_some_and(|k| k != "other")
    {
        return false;
    }
    let title = string(&update["title"]).trim();
    let swarm = &update["_meta"]["antigravity"]["swarm"];
    let named = match string(&swarm["tool"]) {
        "swarm" => true,
        "post_message" | "read_board" | "swarm_wait" => return false,
        _ => matches!(title, "Running swarm" | "Run swarm?" | "Run swarm"),
    };
    if named {
        return [&swarm["action"], &update["rawInput"]["action"]]
            .into_iter()
            .map(|value| string(value).trim())
            .find(|value| !value.is_empty())
            .is_some_and(|action| action.eq_ignore_ascii_case("add"));
    }
    matches!(
        title,
        "Run invoke_subagent"
            | "Run invoke_subagent?"
            | "Running invoke_subagent"
            | "Running start_subagent"
            | "Run start_subagent?"
    )
}

impl Adapter {
    /// Admission can delay the first write. A steer shares the original
    /// prompt's timer, even if its earlier sibling has already answered.
    pub(crate) fn acp_prompt_sent(&mut self, frame: &Value) {
        if let Some(first) = self.turn.acp.watch.first_prompt
            && frame["id"] == first
            && frame["method"] == "session/prompt"
        {
            self.turn.acp.watch.first_prompt = None;
            self.turn.acp.watch.heard();
        }
    }

    pub(crate) fn acp_holding(&self) -> bool {
        self.turn.acp.watch.hold.is_some()
    }

    pub(crate) fn acp_finish_hold(&mut self, cancelled: bool) {
        self.turn.acp.watch.hold = None;
        self.acp_complete(if cancelled { "cancelled" } else { "end_turn" });
    }

    /// The driver re-reads this after every frame, including silent updates.
    pub fn acp_silence_deadline(&self) -> Option<Instant> {
        if self.turn.interrupt.is_some() || !self.active() {
            return None;
        }
        self.turn.acp.watch.deadline()
    }

    /// Ignore a stale wakeup if another frame changed the watch.
    pub fn acp_silence(&mut self) -> Vec<Effect> {
        if self
            .acp_silence_deadline()
            .is_none_or(|by| by > Instant::now())
        {
            return Vec::new();
        }
        if self.acp_holding() {
            self.acp_finish_hold(false);
        } else {
            if let Some(step) = self.acp_step() {
                self.acp_step_failed(&step, false);
            } else if self.turn.acp.notice.is_some() {
                self.acp_quota_failure();
            } else {
                self.fail(failure(concat!(
                    "Antigravity sent nothing for 15 minutes, so the turn was stopped ",
                    "and Antigravity restarted. Send a message to continue"
                )));
            }
            self.pending.clear();
            self.connected = false;
            self.out.extend([Effect::Close, Effect::Terminate]);
        }
        self.drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_the_first_write_excludes_the_admission_wait() -> Result<()> {
        let mut adapter = Adapter::new("agy", json!({}))?;
        adapter.begin("fixture");
        adapter.receive(json!({"id":1,"result":{"agentInfo":{"version":"1.5.0"}}}));
        adapter.receive(json!({"id":2,"result":{}}));
        let first = adapter.receive(json!({"id":3,"result":{"sessionId":"root"}}));
        let [Effect::Write(prompt)] = first.as_slice() else {
            panic!("expected prompt");
        };
        tokio::time::advance(Duration::from_secs(30)).await;
        adapter.acp_prompt_sent(prompt);
        let expiry = Instant::now() + SILENCE;
        assert_eq!(adapter.acp_silence_deadline(), Some(expiry));
        tokio::time::advance(Duration::from_secs(30)).await;
        let steer = adapter.steer("more");
        let [Effect::Write(frame)] = steer.as_slice() else {
            panic!("expected steer");
        };
        adapter.acp_prompt_sent(frame);
        assert_eq!(adapter.acp_silence_deadline(), Some(expiry));
        Ok(())
    }
}
