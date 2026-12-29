//! Decide which output of a kept Claude belongs to the current turn. Claude
//! reads a prompt some time after it is written. Until its echo, anything it
//! says answers an earlier input or work that no turn asked for.
use super::*;

/// How long a kept process has to take the prompt. Other output does not
/// extend this, since a busy process can still ignore the turn.
pub(super) const ECHO_WAIT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Echo {
    /// Set while a kept process still owes the echo.
    by: Option<Instant>,
    /// The prompt came back under the ID it was written with.
    seen: bool,
    /// A kept process did something of its own before the echo.
    stray: bool,
}

impl Echo {
    pub(super) fn expect(&mut self) {
        self.by = Some(Instant::now() + ECHO_WAIT);
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.by
    }
}

impl Adapter {
    /// Returns true if this turn may act on the frame. A new process owes no
    /// echo, but only one that sends it can be kept for another turn.
    pub(super) fn claude_admits(&mut self, frame: &Value, main: bool) -> bool {
        let state = &mut self.turn.claude;
        let kind = string(&frame["type"]);
        let subtype = string(&frame["subtype"]);
        // Older synthetic children repeat the input without a replay flag.
        // The ID is random, so an exact match still proves it was read.
        let own = main
            && kind == "user"
            && (frame["isReplay"].is_null() || frame["isReplay"] == true)
            && state.sent.first().is_some_and(|key| frame["uuid"] == *key);
        let init = main && kind == "system" && subtype == "init";
        let waiting = state.echo.by.is_some();
        if waiting
            && (own || init)
            && let Some(other) = frame["session_id"]
                .as_str()
                .filter(|sid| Some(*sid) != self.thread.as_deref())
        {
            self.claude_elsewhere(other);
            return false;
        }
        if own {
            state.echo.seen = true;
            state.echo.by = None;
            return true;
        }
        if !waiting {
            return true;
        }
        if kind == "control_response" && self.turn.interrupt.is_some() {
            // Claude can take a stop without ever reading the prompt.
            return true;
        }
        let standing = match kind {
            "system" => !matches!(subtype, "compact_boundary" | "background_tasks_changed"),
            "command_lifecycle" | "rate_limit_event" => true,
            _ => false,
        };
        state.echo.stray |= !standing;
        // An init describes the session and a quota reading the login.
        // Claude may not repeat either after the echo.
        init || (main && kind == "rate_limit_event")
    }

    /// The process is answering in a conversation this thread does not own.
    fn claude_elsewhere(&mut self, other: &str) {
        let text = format!(
            "Claude's kept process went on in another session ({}); it was stopped",
            self.tool_label(other)
        );
        // Classify fixed words only. The name is the provider's own text.
        let mut error = failure("Claude's kept process went on elsewhere");
        error["error"] = json!(text);
        self.turn.error = Some(error);
        self.turn.claude.echo.by = None;
        self.connected = false;
        self.out.extend([Effect::Close, Effect::Terminate]);
        self.claude_settle(None);
    }

    pub(crate) fn claude_awaits_echo(&self) -> bool {
        self.turn.claude.echo.by.is_some()
    }

    /// Why the driver must not keep this process after a completed turn. The
    /// next turn could not tell its own output from what came before.
    pub fn claude_unkept(&self) -> Option<&'static str> {
        let echo = &self.turn.claude.echo;
        if self.runtime != Runtime::Claude {
            None
        } else if !self.connected {
            Some("closed")
        } else if echo.stray {
            Some("unattributed_output")
        } else if !echo.seen {
            Some("prompt_not_echoed")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, sleep_until};

    /// A process kept after one turn, with the next prompt written to it.
    fn kept() -> (Adapter, Value) {
        let mut a = Adapter::new("claude", json!({"thread_id":"saved"})).unwrap();
        a.begin("first");
        a.receive(json!({"type":"result","subtype":"success","result":"one"}));
        assert!(!a.active());
        let prompt = a
            .begin("second")
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Write(frame) => Some(frame),
                _ => None,
            })
            .unwrap();
        (a, prompt)
    }

    fn event<'a>(batch: &'a [Effect], kind: &str) -> Option<&'a Value> {
        batch.iter().find_map(|effect| match effect {
            Effect::Event(event) if event["kind"] == kind => Some(event),
            _ => None,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn a_prompt_that_is_never_echoed_fails_at_the_bound_however_busy_claude_is() {
        let (mut a, prompt) = kept();
        let start = Instant::now();
        for frame in [
            json!({"type":"system","subtype":"init","session_id":"saved"}),
            json!({"type":"system","subtype":"session_state_changed","state":"running"}),
            json!({"type":"stream_event","event":{"type":"message_start"}}),
        ] {
            advance(Duration::from_secs(30)).await;
            a.receive(frame);
        }
        sleep_until(a.claude_deadline().unwrap()).await;
        assert_eq!(start.elapsed(), ECHO_WAIT);
        let batch = a.claude_timeout();
        let failed = event(&batch, "turn_failed").unwrap();
        assert_eq!(
            failed["error"],
            "Claude's kept process did not take the message within 120 s; it was stopped"
        );
        assert_eq!(failed["limit"], false);
        assert_eq!(a.claude_unkept(), Some("closed"));
        assert_eq!(a.claude_deadline(), None);
        // The turn is over, so its echo has nothing left to admit.
        assert!(a.receive(prompt).is_empty());
        assert!(!a.active());
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_echo_inside_the_bound_admits_the_answer() {
        let (mut a, prompt) = kept();
        advance(ECHO_WAIT - Duration::from_secs(1)).await;
        assert!(a.receive(prompt).is_empty());
        assert_eq!(a.claude_deadline(), None);
        advance(ECHO_WAIT).await;
        let batch = a.receive(json!({"type":"result","subtype":"success","result":"two"}));
        assert_eq!(event(&batch, "message").unwrap()["text"], "two");
        assert!(event(&batch, "turn_completed").is_some());
        assert_eq!(a.claude_unkept(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_before_the_echo_lifts_the_deadline_but_not_the_fence() {
        let (mut a, _) = kept();
        let stop = a.interrupt();
        let [Effect::Write(stop)] = stop.as_slice() else {
            panic!("missing stop");
        };
        assert_eq!(a.claude_deadline(), None);
        let stale = json!({"type":"result","subtype":"success","result":"old",
            "usage":{"input_tokens":5,"output_tokens":5}});
        assert!(a.receive(stale).is_empty());
        assert!(a.active());
        let batch = a.receive(json!({"type":"control_response",
            "response":{"request_id":stop["request_id"]}}));
        let ended = event(&batch, "turn_completed").unwrap();
        assert_eq!(ended["status"], "interrupted");
        assert!(event(&batch, "tokens").is_none());
        assert!(event(&batch, "message").is_none());
    }
}
