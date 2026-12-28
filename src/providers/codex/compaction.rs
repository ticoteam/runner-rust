//! Only a maintenance request needs both a successful RPC and a terminal
//! notification. They travel on the same pipe, in either order.
use super::*;
use std::time::Duration;
use tokio::time::Instant;

pub(in crate::providers) enum Compaction {
    Opening,
    Requested {
        deadline: Instant,
        result: Option<Result<(), &'static str>>,
    },
    Accepted(Instant),
}

impl Compaction {
    pub(super) fn requested() -> Self {
        Self::Requested {
            deadline: Instant::now() + Duration::from_secs(120),
            result: None,
        }
    }
}

impl Adapter {
    pub(crate) fn compaction_deadline(&self) -> Option<Instant> {
        match self.turn.maintenance.as_ref()? {
            Compaction::Opening => None,
            Compaction::Requested { deadline, .. } | Compaction::Accepted(deadline) => {
                Some(*deadline)
            }
        }
    }

    pub(super) fn compaction_accepted(&mut self) {
        match self.turn.maintenance.take() {
            Some(Compaction::Requested {
                result: Some(outcome),
                ..
            }) => {
                self.end_compaction(outcome);
            }
            Some(Compaction::Requested { result: None, .. }) => {
                self.turn.maintenance = Some(Compaction::Accepted(
                    Instant::now() + Duration::from_secs(540),
                ));
            }
            _ => self.fail(failure("Unexpected compaction response")),
        }
    }

    fn end_compaction(&mut self, outcome: Result<(), &'static str>) {
        if let Some(turn) = self.turn.id.take() {
            self.codex.ended.insert(turn);
        }
        self.turn.id = Some(id());
        match outcome {
            Ok(()) => self.finish(json!({"status":"completed"})),
            Err(reason) => self.fail(failure(reason)),
        }
    }

    /// Ignore unrelated completions. A known maintenance turn must never
    /// terminate a later prompt if another notification arrived first.
    pub(super) fn observe_compaction(
        &mut self,
        method: &str,
        params: &Value,
        thread: Option<&str>,
        turn: Option<&str>,
    ) -> bool {
        if self.turn.maintenance.is_none() {
            return false;
        }
        if matches!(
            method,
            "thread/tokenUsage/updated" | "account/rateLimits/updated"
        ) {
            return false;
        }
        if thread.is_none()
            || thread != self.thread_id()
            || matches!(self.turn.maintenance, Some(Compaction::Opening))
        {
            return true;
        }
        let turn = turn.filter(|id| !id.is_empty());
        if self.turn.id.is_some() && turn.is_some() && turn != self.turn_id() {
            return true;
        }
        let outcome = match method {
            "turn/started" => {
                if let Some(key) = turn {
                    self.turn.id = Some(key.to_owned());
                }
                return true;
            }
            "item/completed" if params["item"]["type"] == "contextCompaction" => Ok(()),
            "thread/compacted" => Ok(()),
            "turn/completed" => match params["turn"]["status"].as_str() {
                Some("completed") => Ok(()),
                Some("interrupted") => Err("Codex compaction interrupted"),
                Some("failed") => {
                    let message = string(&params["turn"]["error"]["message"]);
                    if message.to_ascii_lowercase().contains("context too large") {
                        Err("Codex compaction failed: context too large")
                    } else {
                        Err("Codex compaction failed")
                    }
                }
                _ => return true,
            },
            _ => return true,
        };
        if let Some(key) = turn {
            self.turn.id = Some(key.to_owned());
        }
        match &mut self.turn.maintenance {
            Some(Compaction::Requested { result, .. }) => {
                result.get_or_insert(outcome);
            }
            Some(Compaction::Accepted(_)) => {
                self.turn.maintenance = None;
                self.end_compaction(outcome);
            }
            _ => {}
        }
        true
    }
}
