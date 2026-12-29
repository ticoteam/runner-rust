//! Time limits for the requests before a prompt, and what follows when the
//! saved conversation cannot be continued. Nothing here sends a prompt.
use super::*;
use tokio::time::{Duration, Instant};

const LOST: &str = concat!(
    "No conversation found: Antigravity could not resume the saved ",
    "conversation, so this turn was not sent"
);
const UNCONFIRMED: &str = concat!(
    "No conversation found: Antigravity did not say it resumed the saved ",
    "conversation, so this turn was not sent"
);

pub(super) struct Wait {
    request: u64,
    until: Instant,
}

// A cold start unpacks its runtime, and a long conversation opens slowly.
// Managed fixtures use shorter limits which keep the same order.
fn limit(method: &str, fixture: bool) -> Duration {
    let (real, short) = match method {
        "initialize" => (120, 10),
        "session/new" | "session/load" | "session/resume" => (90, 4),
        _ => (60, 2),
    };
    Duration::from_secs(if fixture { short } else { real })
}

impl Adapter {
    pub(super) fn acp_ask(&mut self, method: &'static str, params: Value) {
        let fixture = string(&self.settings["synthetic_case"]).starts_with("acp-late-");
        self.request(method, params);
        self.turn.acp.wait = Some(Wait {
            request: self.next,
            until: Instant::now() + limit(method, fixture),
        });
    }

    /// When the setup request in flight must be answered. Other traffic does
    /// not move it. There is none once the prompt is ready.
    pub fn acp_open_deadline(&self) -> Option<Instant> {
        if !self.active() || self.turn.interrupt.is_some() {
            return None;
        }
        let wait = self.turn.acp.wait.as_ref()?;
        self.pending
            .contains_key(&wait.request)
            .then_some(wait.until)
    }

    /// Give up on an overdue setup request. Its id is forgotten, so a late
    /// answer changes nothing. A wakeup before the deadline does nothing.
    pub fn acp_open_expired(&mut self) -> Vec<Effect> {
        if self
            .acp_open_deadline()
            .is_none_or(|until| until > Instant::now())
        {
            return Vec::new();
        }
        let method = self
            .turn
            .acp
            .wait
            .take()
            .and_then(|wait| self.pending.remove(&wait.request));
        match method {
            Some("session/load" | "session/resume") => self.acp_replace_or(UNCONFIRMED),
            Some(method) => self.reject_selection(failure(&format!(
                "Antigravity did not answer {method} in time"
            ))),
            None => {}
        }
        if !self.active() {
            // The process may still be busy with the abandoned request.
            self.pending.clear();
            self.connected = false;
            self.out.extend([Effect::Close, Effect::Terminate]);
        }
        self.drain()
    }

    pub(super) fn acp_replace(&mut self) {
        self.acp_replace_or(LOST);
    }

    // The same process opens the replacement. The saved id stays aside until
    // the new conversation shows work or succeeds.
    fn acp_replace_or(&mut self, required: &str) {
        if self.settings["require_existing_session"] == true {
            self.reject_selection(failure(required));
            return;
        }
        self.turn.acp.saved = self.thread.take();
        self.confirmed = false;
        self.acp_open();
    }

    /// A new conversation cannot help without a sign-in or a network. Any
    /// other refusal, a quota included, is about the saved one.
    pub(super) fn acp_open_refused(&mut self, method: &str, error: &Value) {
        let mut details = self.acp_failure(error);
        let reason = string(&details["error"]).to_owned();
        let signed_out = match error["code"].as_i64() {
            Some(-32000) => true,
            Some(-32603) => string(&error["message"]).starts_with("No browser is available here"),
            _ => false,
        };
        if signed_out || reason == "Antigravity could not reach Google (network error)" {
            details["error"] = json!(format!("Antigravity {method} failed: {reason}"));
            self.reject_selection(details);
        } else {
            self.acp_replace();
        }
    }
}
