//! Replace a saved session that Claude cannot find on this computer. The
//! caller launches the successor and supplies a complete prompt. A failed
//! launch leaves the original adapter and its failure unchanged.
use super::*;

const RESTORING: &str =
    "Saved provider session is unavailable; restoring this conversation's context.";
// Claude normally exits by itself. Bound one that keeps its output open.
const EXIT_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Restore {
    /// Human follow-ups written to this process, in order.
    followups: Vec<String>,
    /// Anything except input echoes and results makes a retry unsafe.
    worked: bool,
    /// Claude reported the missing session and has yet to exit.
    exit_by: Option<Instant>,
    /// The process ended with an error and the turn can move to a new one.
    ready: bool,
    /// This process already replaced a missing session.
    replaced: bool,
}

impl Restore {
    pub(super) fn sent(&mut self, text: &str) {
        self.followups.push(text.to_owned());
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.exit_by
    }

    /// Returns true if this output rules out a retry that was waiting for exit.
    pub(super) fn output(&mut self) -> bool {
        self.worked = true;
        self.exit_by.take().is_some()
    }
}

impl Adapter {
    /// Hold the failure of a missing session until the process has exited.
    pub(super) fn claude_missing(&mut self, result: &Value) -> bool {
        let saved = self.confirmed || self.settings["fork_from"].is_string();
        let state = &mut self.turn.claude.restore;
        if !saved
            || state.worked
            || state.replaced
            || self.turn.interrupt.is_some()
            || self.settings["require_existing_session"] == true
            || !errors::missing_session(result)
        {
            return false;
        }
        state
            .exit_by
            .get_or_insert_with(|| Instant::now() + EXIT_WAIT);
        true
    }

    pub(super) fn claude_missing_exit(&mut self, code: i32) {
        let state = &mut self.turn.claude.restore;
        state.ready = state.exit_by.take().is_some() && code != 0 && self.turn.interrupt.is_none();
    }

    /// After exit, prepare a new process for the same thread and turn. The
    /// caller must discard the failed batch if it launches this adapter.
    pub fn claude_replacement(&self) -> Option<Self> {
        let state = &self.turn.claude.restore;
        if self.active() || !state.ready {
            return None;
        }
        let mut settings = self.settings.clone();
        let fields = settings.as_object_mut()?;
        fields.remove("thread_id");
        fields.remove("fork_from");
        let mut next = Self::new("claude", settings).ok()?;
        // Keep the public thread ID, but open it as a new provider session.
        next.thread.clone_from(&self.thread);
        next.claude_meter = Meter::zero();
        next.turn = Turn {
            id: self.turn.id.clone(),
            active: true,
            claude: Stream {
                usage: self.turn.claude.usage.clone(),
                restore: Restore {
                    followups: state.followups.clone(),
                    replaced: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        Some(next)
    }

    /// Start the successor. The last effect is always its prompt, so a goal
    /// can be applied to it before the carried messages are written.
    pub fn claude_restart(&mut self, prompt: &str) -> Vec<Effect> {
        if !self.claude_restored() || self.connected || !self.active() {
            return Vec::new();
        }
        self.turn.prompt = prompt.to_owned();
        self.emit("diagnostic", json!({"text":RESTORING}));
        self.claude_input(prompt, false);
        self.connected = true;
        self.drain()
    }

    /// Write each carried message once, behind the prompt and ahead of any
    /// newer steer. They cannot interrupt a step, so they have no priority.
    pub fn claude_requeue(&mut self) -> Vec<Effect> {
        if !self.claude_restored() || !self.connected || !self.active() {
            return Vec::new();
        }
        for text in std::mem::take(&mut self.turn.claude.restore.followups) {
            self.claude_input(&text, false);
        }
        self.drain()
    }

    pub fn claude_restored(&self) -> bool {
        self.turn.claude.restore.replaced
    }
}
