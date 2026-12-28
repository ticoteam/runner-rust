//! The driver owns both the timer and the next frame. Re-reading the map
//! when the timer fires makes an old wakeup harmless after recovery.
use super::*;
use std::time::Duration;
use tokio::time::Instant;

const BUDGET: Duration = Duration::from_secs(600);

struct Notice {
    thread: String,
    until: Instant,
    error: Value,
}

#[derive(Default)]
pub(super) struct Retries {
    pending: HashMap<String, Notice>,
    // A local failure settles the attempt, but only turn/completed releases
    // the process. The key is the Codex turn id, as in Session::ended.
    interrupted: HashMap<String, String>,
    accelerate: bool,
}

impl Retries {
    pub(super) fn stalled(&self) -> bool {
        !self.interrupted.is_empty()
    }
}

fn model_output(method: &str, params: &Value) -> bool {
    match method {
        "item/agentMessage/delta"
        | "item/reasoning/summaryTextDelta"
        | "item/reasoning/textDelta"
        | "item/plan/delta" => true,
        "item/started" => !matches!(
            string(&params["item"]["type"]),
            "" | "subAgentActivity" | "userMessage" | "contextCompaction"
        ),
        _ => false,
    }
}

impl Adapter {
    pub(crate) fn codex_child_event(&self, event: &Value) -> bool {
        self.codex
            .children
            .contains_key(string(&event["thread_id"]))
    }

    pub(crate) fn accelerate_codex_retry_fixture(&mut self) {
        if matches!(
            self.settings["synthetic_case"].as_str(),
            Some("retry-child" | "retry-refused")
        ) {
            self.codex.retries.accelerate = true;
        }
    }

    pub(super) fn observe_codex_retry(
        &mut self,
        thread: &str,
        turn: &str,
        method: &str,
        p: &Value,
    ) {
        if thread.trim().is_empty() || turn.trim().is_empty() {
            return;
        }
        let retries = &mut self.codex.retries;
        if method == "turn/completed" && retries.interrupted.get(turn).is_some_and(|t| t == thread)
        {
            retries.interrupted.remove(turn);
        }
        if self.codex.ended.contains(turn)
            || retries
                .pending
                .get(turn)
                .is_some_and(|n| n.thread != thread)
        {
            return;
        }
        let retry = method == "error" && p["willRetry"] == true;
        if retry && self.turn.active && self.turn.interrupt.is_none() {
            let budget = if retries.accelerate {
                Duration::from_millis(50)
            } else {
                BUDGET
            };
            if let Some(notice) = retries.pending.get_mut(turn) {
                notice.error = p["error"].clone();
            } else {
                retries.pending.insert(
                    turn.into(),
                    Notice {
                        thread: thread.into(),
                        until: Instant::now() + budget,
                        error: p["error"].clone(),
                    },
                );
            }
        } else if method == "turn/completed" || (method == "error" && !retry) {
            retries.pending.remove(turn);
            if self.codex.children.contains_key(thread) {
                self.codex.ended.insert(turn.into());
            }
        } else if model_output(method, p) {
            retries.pending.remove(turn);
        }
    }

    pub fn codex_retry_deadline(&self) -> Option<Instant> {
        if !self.active() || self.turn.interrupt.is_some() {
            return None;
        }
        self.codex.retries.pending.values().map(|n| n.until).min()
    }

    pub fn codex_retry_pending(&self) -> bool {
        let retries = &self.codex.retries;
        !retries.pending.is_empty() || retries.stalled()
    }

    pub fn expire_codex_retries(&mut self) -> Vec<Effect> {
        let now = Instant::now();
        if self.codex_retry_deadline().is_none_or(|at| at > now) {
            return Vec::new();
        }
        let mut due: Vec<_> = self
            .codex
            .retries
            .pending
            .extract_if(|_, n| n.until <= now)
            .collect();
        due.sort_unstable_by(|(a, x), (b, y)| x.until.cmp(&y.until).then(a.cmp(b)));
        for (turn, notice) in due {
            let thread = notice.thread;
            let child = self.codex.children.contains_key(&thread);
            if !child
                && (self.thread_id() != Some(thread.as_str())
                    || self.turn_id() != Some(turn.as_str()))
            {
                continue;
            }
            if !self.codex.ended.insert(turn.clone()) {
                continue;
            }
            self.codex
                .retries
                .interrupted
                .insert(turn.clone(), thread.clone());
            let mut fields = error_fields(&notice.error, true);
            fields["error"] = json!(format!(
                "{} (Codex was still retrying 10 minutes after its first retry notice, so the turn was ended)",
                string(&fields["error"])
            ));
            if child {
                self.out
                    .push(event("turn_failed", Some(&thread), Some(&turn), fields));
            } else {
                self.fail(fields);
            }
            self.request("turn/interrupt", json!({"threadId":thread,"turnId":turn}));
            // An interrupt RPC response cannot complete the stalled turn or
            // report a second failure, particularly on a surviving parent.
            self.pending.remove(&self.next);
        }
        self.drain()
    }
}
