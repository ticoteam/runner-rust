//! A parked app server has no attempt to receive a turn. Stop the goal turns
//! it starts by itself, and let go of commands whose process has exited.
//!
//! This is only state. The owner of the pipe feeds it parked frames, writes
//! what `poll_write` returns, and hands it back to the adapter on reuse.
use super::*;
use std::{
    collections::VecDeque,
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::time::{Instant, Sleep, sleep_until};

const PAUSE_WAIT: Duration = Duration::from_secs(5);
/// Covers every page of one terminal check.
const LIST_WAIT: Duration = Duration::from_secs(10);

struct Command {
    thread: String,
    turn: String,
    process: Option<String>,
    reads_only: bool,
    outside: Value,
}

#[derive(Clone)]
struct Target {
    thread: String,
    turn: String,
}

struct Listing {
    target: Target,
    until: Instant,
    cursor: Option<String>,
    live: HashSet<String>,
}

impl Listing {
    fn params(&self) -> Value {
        let mut params = json!({"threadId":self.target.thread});
        if let Some(cursor) = &self.cursor {
            params["cursor"] = json!(cursor);
        }
        params
    }

    /// None leaves all commands running. True ends pagination.
    fn accept(&mut self, page: &Value) -> Option<bool> {
        let data = page["data"].as_array()?;
        self.live.extend(
            data.iter()
                .filter_map(|terminal| terminal["processId"].as_str())
                .map(str::to_owned),
        );
        if let Some(next) = page["nextCursor"].as_str()
            && self.cursor.as_deref() != Some(next)
        {
            self.cursor = Some(next.to_owned());
            return Some(false);
        }
        Some(true)
    }
}

enum Op {
    Pause(Target),
    Interrupt(Target),
    List(Listing),
}

struct Call {
    key: String,
    until: Instant,
    op: Op,
}

#[derive(Default)]
pub(crate) struct CodexPark {
    /// Threads whose goal is active.
    goals: HashSet<String>,
    commands: HashMap<String, Command>,
    // Borrowed from the adapter's session while parked. Only a lent state may
    // replace the session's own records when the pipe comes back.
    lent: bool,
    children: HashMap<String, Option<String>>,
    ended: HashSet<String>,
    /// The latest main turn, which owns any subagent first named now.
    current: Option<String>,
    queue: VecDeque<Op>,
    waiting: Vec<Call>,
    timer: Option<Pin<Box<Sleep>>>,
    serial: u64,
}

impl CodexPark {
    /// Facts needed at the next park, gathered in turns and between them.
    pub(super) fn observe(&mut self, method: &str, p: &Value) {
        let thread = string(&p["threadId"]);
        match method {
            "thread/goal/updated" => self.goal(thread, &p["goal"]["status"]),
            "thread/goal/cleared" => {
                self.goals.remove(thread);
            }
            "item/started" if p["item"]["type"] == "commandExecution" => {
                let item = &p["item"];
                let key = string(&item["id"]);
                if key.is_empty() {
                    return;
                }
                let process = item["processId"].as_str().map(str::to_owned);
                let command = self.commands.entry(key.to_owned()).or_insert_with(|| {
                    let labels = shell_fields(string(&item["command"]));
                    Command {
                        thread: thread.to_owned(),
                        turn: string(&p["turnId"]).to_owned(),
                        process: None,
                        reads_only: labels["reads_only"] == true,
                        outside: labels["outside_actions"].clone(),
                    }
                });
                command.process = process.or_else(|| command.process.take());
            }
            "item/completed" => {
                self.commands.remove(string(&p["item"]["id"]));
            }
            _ => {}
        }
    }

    /// A missing status changes nothing. Every status but active is at rest.
    pub(super) fn goal(&mut self, thread: &str, status: &Value) {
        let Some(status) = status.as_str() else {
            return;
        };
        if status == "active" && !thread.trim().is_empty() {
            self.goals.insert(thread.to_owned());
        } else {
            self.goals.remove(thread);
        }
    }

    /// Read a frame no attempt owns. Returns the items it shows have exited.
    pub(crate) fn receive(&mut self, frame: &Value) -> Vec<String> {
        let Some(method) = frame["method"].as_str() else {
            return self.answered(frame);
        };
        if !frame["id"].is_null() {
            return Vec::new();
        }
        let p = &frame["params"];
        self.observe(method, p);
        let thread = string(&p["threadId"]);
        let turn = string(&p["turn"]["id"]);
        match method {
            "thread/started" => {
                let child = &p["thread"];
                let parent = child["parentThreadId"]
                    .as_str()
                    .or_else(|| {
                        child
                            .pointer("/source/subAgent/thread_spawn/parent_thread_id")
                            .and_then(Value::as_str)
                    })
                    .unwrap_or_default();
                self.adopt(parent, string(&child["id"]));
            }
            "item/started" | "item/completed" if p["item"]["type"] == "subAgentActivity" => {
                self.adopt(thread, string(&p["item"]["agentThreadId"]));
            }
            "turn/started" if !thread.trim().is_empty() && !turn.trim().is_empty() => {
                // The next attempt must never take this turn for its own, so
                // it counts as ended here whether or not it is stopped. The
                // set also makes a repeated start harmless.
                if !self.children.contains_key(thread) && self.ended.insert(turn.to_owned()) {
                    self.current = Some(turn.to_owned());
                    if self.goals.contains(thread) {
                        self.queue.push_back(Op::Pause(Target {
                            thread: thread.to_owned(),
                            turn: turn.to_owned(),
                        }));
                    }
                }
            }
            "turn/completed" if !turn.trim().is_empty() => {
                self.ended.insert(turn.to_owned());
                self.check_commands();
            }
            _ => {}
        }
        Vec::new()
    }

    fn adopt(&mut self, parent: &str, child: &str) {
        if parent.trim().is_empty() || child.trim().is_empty() || parent == child {
            return;
        }
        let owner = match self.children.get(parent) {
            Some(turn) => turn.clone(),
            None => self.current.clone(),
        };
        self.children.entry(child.to_owned()).or_insert(owner);
    }

    /// Codex can end a turn without completing a command whose shell is
    /// gone. Ask which terminals still live before letting it hold a process.
    fn check_commands(&mut self) {
        let until = Instant::now() + LIST_WAIT;
        let mut targets: Vec<_> = self
            .commands
            .values()
            .filter(|c| !c.thread.is_empty() && self.ended.contains(&c.turn))
            .map(|c| (c.thread.clone(), c.turn.clone()))
            .collect();
        targets.sort_unstable();
        targets.dedup();
        for (thread, turn) in targets {
            let asked = self
                .queue
                .iter()
                .chain(self.waiting.iter().map(|call| &call.op))
                .any(|op| match op {
                    Op::List(list) => list.target.thread == thread && list.target.turn == turn,
                    _ => false,
                });
            if !asked {
                self.queue.push_back(Op::List(Listing {
                    target: Target { thread, turn },
                    until,
                    cursor: None,
                    live: HashSet::new(),
                }));
            }
        }
    }

    fn answered(&mut self, frame: &Value) -> Vec<String> {
        let position = self.waiting.iter().position(|call| frame["id"] == call.key);
        let Some(position) = position else {
            return Vec::new();
        };
        match self.waiting.swap_remove(position).op {
            Op::Pause(target) => {
                // A refused pause leaves the goal active, so any later turn
                // is stopped as well. This one is interrupted either way.
                if frame["error"].is_null() {
                    self.goals.remove(&target.thread);
                }
                self.queue.push_front(Op::Interrupt(target));
                Vec::new()
            }
            Op::List(list) => self.listed(list, &frame["result"]),
            Op::Interrupt(_) => Vec::new(),
        }
    }

    fn listed(&mut self, mut list: Listing, page: &Value) -> Vec<String> {
        match list.accept(page) {
            None => return Vec::new(),
            Some(false) => {
                self.queue.push_back(Op::List(list));
                return Vec::new();
            }
            Some(true) => {}
        }
        let exited = self.exited(&list);
        for item in &exited {
            self.commands.remove(item);
        }
        exited
    }

    fn exited(&self, list: &Listing) -> Vec<String> {
        let claimed: HashSet<&str> = self
            .commands
            .values()
            .filter_map(|command| command.process.as_deref())
            .collect();
        // Codex might never name a command's process. Any live terminal that
        // no other command names could be the one it is running in.
        let unclaimed = list.live.iter().any(|p| !claimed.contains(p.as_str()));
        self.commands
            .iter()
            .filter(|(_, c)| c.thread == list.target.thread && c.turn == list.target.turn)
            .filter(|(_, c)| match &c.process {
                Some(process) => !list.live.contains(process),
                None => !unclaimed,
            })
            .map(|(item, _)| item.clone())
            .collect()
    }

    /// The next request to write. Pending registers the earliest deadline,
    /// so an unanswered pause still leads to its interrupt.
    pub(crate) fn poll_write(&mut self, cx: &mut Context<'_>) -> Poll<Value> {
        loop {
            let now = Instant::now();
            while let Some(late) = self.waiting.iter().position(|call| call.until <= now) {
                if let Op::Pause(target) = self.waiting.swap_remove(late).op {
                    self.queue.push_front(Op::Interrupt(target));
                }
            }
            if let Some(op) = self.queue.pop_front() {
                return Poll::Ready(self.request(op, now));
            }
            let Some(until) = self.waiting.iter().map(|call| call.until).min() else {
                self.timer = None;
                return Poll::Pending;
            };
            let timer = self
                .timer
                .get_or_insert_with(|| Box::pin(sleep_until(until)));
            if timer.deadline() != until {
                timer.as_mut().reset(until);
            }
            ready!(timer.as_mut().poll(cx));
            self.timer = None;
        }
    }

    fn request(&mut self, op: Op, now: Instant) -> Value {
        // Adapter requests have numeric ids. A string id keeps an answer that
        // arrives in a later attempt from matching any of them.
        self.serial += 1;
        let key = format!("park:{}", self.serial);
        let (method, params, until) = match &op {
            Op::Pause(target) => (
                "thread/goal/set",
                json!({"threadId":target.thread,"status":"paused"}),
                Some(now + PAUSE_WAIT),
            ),
            Op::Interrupt(target) => (
                "turn/interrupt",
                json!({"threadId":target.thread,"turnId":target.turn}),
                None,
            ),
            Op::List(list) => (
                "thread/backgroundTerminals/list",
                list.params(),
                Some(list.until),
            ),
        };
        let frame = json!({"jsonrpc":"2.0","id":key,"method":method,"params":params});
        // Nothing depends on the interrupt's answer.
        if let Some(until) = until {
            self.waiting.push(Call { key, until, op });
        }
        frame
    }

    /// A goal turn still has to be stopped before anyone writes a prompt.
    pub(crate) fn stopping(&self) -> bool {
        self.queue
            .iter()
            .chain(self.waiting.iter().map(|call| &call.op))
            .any(|op| matches!(op, Op::Pause(_) | Op::Interrupt(_)))
    }

    /// The next attempt does not wait for terminal checks. Commands they
    /// would have released are checked again at its own park.
    pub(crate) fn drop_checks(&mut self) {
        self.queue.retain(|op| !matches!(op, Op::List(_)));
        self.waiting.retain(|call| !matches!(call.op, Op::List(_)));
    }
}

impl Adapter {
    /// Pin parity: a process asked for `/compact` is not kept, because the
    /// request is answered before the compaction it starts has finished.
    pub fn codex_parkable(&self) -> bool {
        self.runtime != Runtime::Codex
            || (!self.codex_retry_pending()
                && !self.codex.manual_compact
                && self.turn.maintenance.is_none())
    }

    /// Lend the session's turn and subagent records to the parked reader.
    pub(crate) fn park_codex(&mut self) -> CodexPark {
        let mut park = std::mem::take(&mut self.codex.park);
        park.children = std::mem::take(&mut self.codex.children);
        park.ended = std::mem::take(&mut self.codex.ended);
        park.current = self.turn.id.clone();
        park.lent = true;
        park.check_commands();
        park
    }

    /// Reclaiming twice, or from a pipe parked on its own, changes nothing.
    pub(crate) fn resume_codex(&mut self, mut park: CodexPark) {
        if !std::mem::take(&mut park.lent) {
            return;
        }
        self.codex.children = std::mem::take(&mut park.children);
        self.codex.ended = std::mem::take(&mut park.ended);
        // Anything still unanswered belonged to the parked interval.
        park.queue.clear();
        park.waiting.clear();
        park.timer = None;
        self.codex.park = park;
    }
}

/// The active driver owns the adapter exclusively until it either receives
/// a complete list or abandons this check. Nothing is lent to the idle reader.
pub(crate) struct TerminalCheck(Listing);

impl TerminalCheck {
    pub(crate) fn deadline(&self) -> Instant {
        self.0.until
    }

    pub(crate) fn request(&self) -> Value {
        json!({"jsonrpc":"2.0","id":format!("settle:{}", id()),
            "method":"thread/backgroundTerminals/list","params":self.0.params()})
    }

    pub(crate) fn accept(&mut self, page: &Value) -> Option<bool> {
        // A malformed terminal is not evidence of an empty terminal list.
        if page["data"]
            .as_array()?
            .iter()
            .any(|row| row["processId"].as_str().is_none_or(|key| key.is_empty()))
            || !(page["nextCursor"].is_null() || page["nextCursor"].is_string())
        {
            return None;
        }
        self.0.accept(page)
    }

    pub(crate) fn finish(self, adapter: &mut Adapter) -> Vec<Effect> {
        let park = &mut adapter.codex.park;
        let mut exited = park.exited(&self.0);
        exited.sort_unstable();
        exited
            .into_iter()
            .filter_map(|key| {
                let command = park.commands.remove(&key)?;
                Some(event(
                    "tool",
                    Some(&command.thread),
                    Some(&command.turn),
                    json!({"tool":"shell","item_id":key,"parent_id":null,"status":"interrupted",
                       "reads_only":command.reads_only,"outside_actions":command.outside}),
                ))
            })
            .collect()
    }
}

impl Adapter {
    pub(crate) fn command_check(&self, end: &Value) -> Option<TerminalCheck> {
        let thread = end["thread_id"].as_str()?;
        let turn = end["turn_id"].as_str()?;
        if thread.is_empty()
            || turn.is_empty()
            || self.thread_id() != Some(thread)
            || self.turn_id() != Some(turn)
            || !self.codex.ended.contains(turn)
            || !self
                .codex
                .park
                .commands
                .values()
                .any(|c| c.turn == turn && c.thread == thread)
        {
            return None;
        }
        Some(TerminalCheck(Listing {
            target: Target {
                thread: thread.to_owned(),
                turn: turn.to_owned(),
            },
            until: Instant::now() + LIST_WAIT,
            cursor: None,
            live: HashSet::new(),
        }))
    }
}
