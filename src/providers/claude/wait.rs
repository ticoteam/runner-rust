//! Bound how long an answered turn waits on background shells alone. The
//! adapter decides when to stop waiting. Its driver owns the processes, so it
//! names the shells that stay before the turn is completed.
use super::*;

/// How much of a shell's command is remembered.
pub(super) const COMMAND_CHARS: usize = 300;
const DEFAULT_WAIT_SECS: f64 = 300.0;

/// One entry of Claude's session snapshot that holds the turn open.
pub(super) struct Task {
    pub(super) id: String,
    description: String,
    /// A command. Anything else, such as a subagent, is model work.
    shell: bool,
}

impl Task {
    pub(super) fn listed(snapshot: &Value) -> Vec<Self> {
        list(snapshot)
            .iter()
            .filter(|task| task["ambient"] != true && task["awaited"] != true)
            .map(|task| Self {
                id: string(&task["task_id"]).to_owned(),
                description: string(&task["description"]).to_owned(),
                shell: matches!(string(&task["task_type"]), "local_bash" | "monitor"),
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Wait {
    since: Option<Instant>,
    /// The bound has passed and the driver is looking for the shells.
    ending: bool,
}

impl Wait {
    /// New input was written, so the turn no longer waits on shells alone.
    pub(super) fn reset(&mut self) {
        self.since = None;
    }

    pub(super) fn ending(&self) -> bool {
        self.ending
    }
}

/// Zero, negative and non-finite settings wait for as long as the shells run.
fn limit(settings: &Value) -> Option<Duration> {
    let value = &settings["background_wait_s"];
    let seconds = value
        .as_f64()
        .or_else(|| string(value).trim().parse().ok())
        .unwrap_or(DEFAULT_WAIT_SECS);
    if seconds <= 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(seconds).ok()
}

/// What a command that does nothing but watch CI is waiting for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiWatch {
    PullRequest(u64),
    Run(u64),
}

impl CiWatch {
    fn of(command: &str) -> Option<Self> {
        let mut words = command
            .split_whitespace()
            .skip_while(|word| *word != "gh")
            .peekable();
        let topic = loop {
            // Skip a `gh` that is an argument or runs another subcommand.
            let word = words.next()?;
            if word == "gh"
                && let Some(topic) = words.next_if(|next| matches!(*next, "pr" | "run"))
            {
                break topic;
            }
        };
        let action = words.next()?;
        let args: Vec<_> = words.collect();
        // Work after the watch would be lost if only the watch were tracked.
        if action.contains([';', '|'])
            || args
                .iter()
                .any(|word| word.contains([';', '|']) || word.contains("&&"))
        {
            return None;
        }
        let number = args
            .iter()
            .find(|word| word.bytes().all(|byte| byte.is_ascii_digit()))?
            .parse()
            .ok()?;
        match (topic, action) {
            ("pr", "checks") if args.contains(&"--watch") => Some(Self::PullRequest(number)),
            ("run", "watch") => Some(Self::Run(number)),
            _ => None,
        }
    }

    fn record(self) -> Value {
        match self {
            Self::PullRequest(number) => json!({"pr":number}),
            Self::Run(id) => json!({"run":id}),
        }
    }
}

/// A background command the turn was waiting on.
#[derive(Debug)]
pub struct Shell {
    pub task_id: String,
    pub description: String,
    pub command: Option<String>,
    pub ci_watch: Option<CiWatch>,
    process: Option<(u32, String)>,
}

impl Shell {
    /// Name the process that stays. Claude gives each task its own output
    /// file, so any other file means the process is not this shell.
    pub fn retain(&mut self, pid: u32, output_file: &str) -> bool {
        let own = !self.task_id.is_empty()
            && output_file.ends_with(&format!("/tasks/{}.output", self.task_id));
        if own {
            self.process = Some((pid, output_file.to_owned()));
        }
        own
    }

    pub fn retained(&self) -> bool {
        self.process.is_some()
    }
}

/// The shells left when the wait ran out. Commands, files and process numbers
/// are for this computer only and never appear in an adapter event.
#[derive(Debug)]
pub struct Held {
    pub waited: Duration,
    pub shells: Vec<Shell>,
    /// Where the driver collects exit codes, if it can.
    pub status_file: Option<String>,
    /// Claude's other processes that the driver stopped.
    pub stopped: Vec<u32>,
}

impl Held {
    fn kept(&self) -> usize {
        self.shells.iter().filter(|shell| shell.retained()).count()
    }

    /// The private record for whatever watches the shells after the turn.
    pub fn record(&self) -> Value {
        let kept: Vec<_> = self
            .shells
            .iter()
            .filter_map(|shell| {
                let (pid, output) = shell.process.as_ref()?;
                let mut row = json!({"task_id":shell.task_id,"description":shell.description,
                    "pid":pid,"output_file":output});
                if let Some(command) = &shell.command {
                    row["command"] = json!(command);
                }
                if let Some(watch) = shell.ci_watch {
                    row["ci_watch"] = watch.record();
                }
                Some(row)
            })
            .collect();
        json!({"kept":kept,"status_file":self.status_file,"stopped":self.stopped})
    }
}

impl Adapter {
    fn claude_only_waiting(&self) -> bool {
        let state = &self.turn.claude;
        self.runtime == Runtime::Claude
            && self.active()
            && self.turn.interrupt.is_none()
            && !state.wait.ending
            && state.answered.is_some()
            && state.unread.is_empty()
            && !state.background.is_empty()
            && state.background.iter().all(|task| task.shell)
    }

    /// Call after each frame. Model work and finished tasks stop the clock.
    /// The next frame that is neither can start it again from zero.
    pub(super) fn claude_track_wait(&mut self, frame: &Value) {
        let worked = match string(&frame["type"]) {
            "assistant" | "stream_event" => true,
            "user" => {
                let uuid = string(&frame["uuid"]);
                frame["isReplay"] != true && !self.turn.claude.sent.iter().any(|key| key == uuid)
            }
            _ => frame["subtype"] == "task_notification",
        };
        let waiting = !worked && self.claude_only_waiting();
        let since = &mut self.turn.claude.wait.since;
        if waiting {
            since.get_or_insert_with(Instant::now);
        } else {
            *since = None;
        }
    }

    /// When the driver should call `claude_wait_expired`, if the turn has
    /// answered and only shells hold it open.
    pub fn claude_wait_deadline(&self) -> Option<Instant> {
        if !self.claude_only_waiting() {
            return None;
        }
        // A bound past the end of the clock never expires.
        self.turn
            .claude
            .wait
            .since?
            .checked_add(limit(&self.settings)?)
    }

    /// Stop accepting input once the wait has run out. The driver then finds
    /// the shells, marks those it keeps and calls `claude_wait_finish`. It
    /// should not feed more provider output to the adapter in between.
    pub fn claude_wait_expired(&mut self) -> Option<Held> {
        if Instant::now() < self.claude_wait_deadline()? {
            return None;
        }
        let waited = limit(&self.settings)?;
        let state = &self.turn.claude;
        let shells = state
            .background
            .iter()
            .map(|task| {
                let command = state
                    .calls_by_task
                    .get(&task.id)
                    .and_then(|call| state.tools.get(call))
                    .map(|call| call.command.clone())
                    .filter(|command| !command.is_empty());
                Shell {
                    task_id: task.id.clone(),
                    description: self.tool_label(&task.description),
                    // A cut command could hide more work after the watch.
                    ci_watch: command
                        .as_deref()
                        .filter(|command| command.chars().count() < COMMAND_CHARS)
                        .and_then(CiWatch::of),
                    command,
                    process: None,
                }
            })
            .collect();
        let wait = &mut self.turn.claude.wait;
        wait.ending = true;
        wait.since = None;
        Some(Held {
            waited,
            shells,
            status_file: None,
            stopped: Vec::new(),
        })
    }

    /// Complete the turn with its answer. The shells come back only if the
    /// turn still ended on its wait. Without them the driver must stop all it
    /// found, because a stop or an exit got there first.
    pub fn claude_wait_finish(&mut self, held: Held) -> (Vec<Effect>, Option<Held>) {
        if !self.active() || !self.turn.claude.wait.ending {
            return (Vec::new(), None);
        }
        let stopped = self.turn.interrupt.is_some();
        if !stopped {
            let names: Vec<_> = held
                .shells
                .iter()
                .map(|shell| shell.description.as_str())
                .collect();
            let text = format!(
                "Turn ended: background wait. The answer was in and only background commands were left: {}.",
                names.join("; ")
            );
            self.emit(
                "diagnostic",
                json!({"text":text,"background_wait":{"waited_s":held.waited.as_secs(),
                    "commands":held.shells.len(),"kept":held.kept()}}),
            );
        }
        self.claude_wait_answer();
        // This process still lists the shells. Never give it another turn.
        self.connected = false;
        self.out.push(Effect::Close);
        if stopped {
            self.out.push(Effect::Terminate);
        }
        (self.drain(), (!stopped).then_some(held))
    }

    /// The answer was in before the wait ended, so it stands even if Claude
    /// exits while the driver looks for the shells. A stop still wins.
    pub(super) fn claude_wait_answer(&mut self) {
        let stop = self.turn.claude.answered.take().map(|answer| {
            if let Some(text) = answer.text {
                self.turn.reply = text;
            }
            answer.stop_reason
        });
        self.claude_settle(stop);
    }
}
