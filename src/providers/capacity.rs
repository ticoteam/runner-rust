//! Codex can continue an overloaded turn in the same live thread. The driver
//! controls the delay, retry count and lease. The adapter owns turn identity.
use super::{Adapter, Effect, Runtime, Value};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Default, PartialEq)]
pub(super) enum Retry {
    #[default]
    None,
    Eligible,
    Starting,
}

// Only consulted for errors already classified as limits. A short delay is
// evidence of congestion unless the provider also identifies an account hold.
pub(super) fn busy(text: &str) -> bool {
    static BUSY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\boverloaded(_error)?\b|model is at capacity|no capacity available|",
            r"\b(http|status|code) 503\b|",
            r"\b(try again|retry) (in|after) [0-9]+(\.[0-9]+)? ?(s|secs?|seconds)\b"
        ))
        .unwrap()
    });
    static HOLD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)quota|billing|\bresets?\b|usage_limit_reached|",
            r"(weekly|session|usage|spend(ing)?|monthly) limit|",
            r"insufficient[ _]credits|credit balance is too low|out_of_credit|",
            r"api_error_402\b|\b(http|status|code|api error)[: ]+402\b|\b402 payment required\b"
        ))
        .unwrap()
    });
    BUSY.is_match(text) && !HOLD.is_match(text)
}

impl Adapter {
    pub fn can_retry_capacity(&self, failed: &Value) -> bool {
        self.runtime == Runtime::Codex
            && self.connected
            && !self.active()
            && self.turn.capacity == Retry::Eligible
            && self.turn.interrupt.is_none()
            && !self.goal_running()
            && !self.goal_controlled()
            && self.pause_note().is_none()
            && !matches!(
                self.turn.prompt.split_whitespace().next(),
                Some("/goal" | "/compact" | "/review")
            )
            && failed["kind"] == "turn_failed"
            && failed["limit"] == true
            && failed["capacity"] == true
            && failed["thread_id"].as_str() == self.thread_id()
            && failed["turn_id"].as_str() == self.turn_id()
    }

    /// Recheck the failure after the wait. An empty batch is definitely unsent.
    pub fn retry_capacity(&mut self, failed: &Value) -> Vec<Effect> {
        if !self.can_retry_capacity(failed) {
            return Vec::new();
        }
        let batch = self.begin_followup("");
        self.turn.capacity = Retry::Starting;
        batch
    }

    /// A write error, rejected RPC or process exit cannot prove that the
    /// provider never began work. Only a new turn id resolves this ambiguity.
    pub fn capacity_start_pending(&self) -> bool {
        self.turn.capacity == Retry::Starting
    }
}
