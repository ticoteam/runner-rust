//! Decides which processes an ended turn left behind and describes the ones
//! that were stopped. Everything here works on typed snapshots. The caller
//! takes them, sends every signal and owns every process handle.
use crate::redaction::Redactor;
use anyhow::{Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

const MASK: &str = "••••";
/// Distinct commands named in one report.
const NAMED: usize = 5;
/// Characters of a command kept in memory, and shown in a report.
const KEPT: usize = 120;
const SHOWN: usize = 80;

/// A process number can be used again. Its start time tells the two apart.
/// Any clock works if it never runs backwards within one sweep.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Identity {
    pub pid: u32,
    pub start: u64,
}

#[derive(Clone, Debug)]
pub struct Process {
    pub id: Identity,
    pub parent: u32,
    pub group: u32,
    pub session: Option<u32>,
    /// Exited but not reaped, so its number is still taken.
    pub zombie: bool,
    /// The turn mark in its environment, if it has one that could be read.
    pub mark: Option<String>,
    /// Listed in a resource scope that belongs to this turn.
    pub scoped: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkFailure {
    NotStarted,
    Unreadable,
    TimedOut,
}

impl MarkFailure {
    fn text(self) -> &'static str {
        match self {
            Self::NotStarted => "Could not start the Docker turn mark reader.",
            Self::Unreadable => "Could not read Docker turn marks.",
            Self::TimedOut => "Timed out reading Docker turn marks.",
        }
    }
}

/// The processes at one moment, always including the runner itself.
#[derive(Clone, Debug)]
pub struct Snapshot {
    runner: Process,
    rows: BTreeMap<u32, Process>,
    failure: Option<MarkFailure>,
}

impl Snapshot {
    pub fn new(runner: Identity, processes: impl IntoIterator<Item = Process>) -> Result<Self> {
        let mut rows = BTreeMap::new();
        for row in processes {
            let pid = row.id.pid;
            ensure!(rows.insert(pid, row).is_none(), "repeated process number");
        }
        let own = rows.get(&runner.pid).filter(|p| p.id == runner).cloned();
        // Without this row we cannot tell the runner's own group from a turn's.
        let Some(runner) = own else {
            anyhow::bail!("snapshot does not include the runner");
        };
        Ok(Self {
            runner,
            rows,
            failure: None,
        })
    }

    /// Marks could not be read this time, so ignore any on these rows.
    pub fn without_marks(mut self, why: MarkFailure) -> Self {
        self.failure = Some(why);
        self
    }

    fn running(&self, id: Identity) -> bool {
        self.rows
            .get(&id.pid)
            .is_some_and(|p| p.id == id && !p.zombie)
    }
}

/// What identifies one turn's processes, and which of them stay.
#[derive(Clone, Debug, Default)]
pub struct Turn {
    /// Empty when the turn's processes carry no mark.
    pub mark: String,
    /// Harness processes started in a group and session of their own.
    pub leaders: Vec<Identity>,
    /// These stay, but what they started does not.
    pub keep: Vec<Identity>,
    /// These stay with everything below them.
    pub keep_trees: Vec<Identity>,
}

struct Stopped {
    id: Identity,
    command: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The payload of the turn's `diagnostic` event.
    pub diagnostic: Value,
    /// Program names only, for the runner's log. Empty if nothing stopped.
    pub programs: String,
}

/// One turn's sweep. Observe while the turn runs, ideally also just before a
/// leader is reaped, so processes that later change group are still known.
pub struct Sweep {
    turn: Turn,
    redactor: Redactor,
    members: HashSet<Identity>,
    /// Whether each mark read so far was this turn's.
    marks: HashMap<Identity, bool>,
    offered: HashSet<Identity>,
    signaled: Vec<Stopped>,
    failure: Option<MarkFailure>,
}

impl Sweep {
    pub fn new(turn: Turn, redactor: Redactor) -> Result<Self> {
        ensure!(
            turn.leaders.iter().all(|l| l.pid > 1),
            "invalid harness process"
        );
        Ok(Self {
            members: turn.leaders.iter().copied().collect(),
            turn,
            redactor,
            marks: HashMap::new(),
            offered: HashSet::new(),
            signaled: Vec::new(),
            failure: None,
        })
    }

    pub fn observe(&mut self, view: &Snapshot) {
        // While a group has members, its number cannot go to a new process.
        // Once another process has it, the old group is gone for good.
        self.turn
            .leaders
            .retain(|l| view.rows.get(&l.pid).is_none_or(|p| p.id == *l));
        if view.failure.is_some() {
            self.failure = self.failure.or(view.failure);
        } else if !self.turn.mark.is_empty() {
            for row in view.rows.values().filter(|p| !p.zombie) {
                if let Some(mark) = &row.mark {
                    self.marks.insert(row.id, *mark == self.turn.mark);
                }
            }
        }
        while self.follow(view) {}
    }

    /// Add the processes one step away from those already known.
    fn follow(&mut self, view: &Snapshot) -> bool {
        let mut groups: HashSet<u32> = self.turn.leaders.iter().map(|l| l.pid).collect();
        let mut sessions = groups.clone();
        for row in view.rows.values() {
            if !row.zombie && self.members.contains(&row.id) && !self.foreign(row) {
                groups.insert(row.group);
                sessions.extend(row.session);
            }
        }
        // A child that never left the runner's group says nothing about the
        // others in it. The same goes for init's group in a container.
        for shared in [0, 1, view.runner.group] {
            groups.remove(&shared);
        }
        for shared in [Some(0), Some(1), view.runner.session]
            .into_iter()
            .flatten()
        {
            sessions.remove(&shared);
        }
        let found: Vec<_> = view
            .rows
            .values()
            .filter(|p| p.id != view.runner.id && p.id.pid > 1)
            .filter(|p| !self.members.contains(&p.id) && !self.foreign(p))
            .filter(|p| {
                groups.contains(&p.group)
                    || p.session.is_some_and(|s| sessions.contains(&s))
                    || parent(view, p)
                        .is_some_and(|up| self.members.contains(&up.id) && !self.foreign(up))
            })
            .map(|p| p.id)
            .collect();
        let more = !found.is_empty();
        self.members.extend(found);
        more
    }

    /// Another turn's mark outweighs any group, session, scope or parent.
    fn foreign(&self, row: &Process) -> bool {
        self.marks.get(&row.id) == Some(&false)
    }

    /// This turn's processes that still run and should not, by number.
    pub fn leftovers(&mut self, view: &Snapshot) -> Vec<Identity> {
        self.observe(view);
        let left: Vec<_> = view
            .rows
            .values()
            .filter(|p| p.id.pid > 1 && p.id != view.runner.id && !p.zombie)
            .filter(|p| {
                self.marks
                    .get(&p.id)
                    .copied()
                    .unwrap_or_else(|| p.scoped || self.members.contains(&p.id))
            })
            .filter(|p| !self.turn.keep.contains(&p.id) && !self.in_kept_tree(view, p))
            .map(|p| p.id)
            .collect();
        self.offered.extend(&left);
        left
    }

    fn in_kept_tree(&self, view: &Snapshot, row: &Process) -> bool {
        let mut at = Some(row);
        // A table read while it changes can contain a cycle.
        for _ in 0..view.rows.len() {
            let Some(row) = at else { break };
            if self.turn.keep_trees.contains(&row.id) {
                return true;
            }
            at = parent(view, row);
        }
        false
    }

    /// Record a signal that was delivered. `command` is the full command line
    /// with its arguments joined by spaces, so a value that crosses the
    /// display limit is still masked. Only the masked start of it is kept.
    pub fn signaled(&mut self, id: Identity, command: &str) -> Result<()> {
        ensure!(self.offered.contains(&id), "process is not this turn's");
        if self.signaled.iter().all(|s| s.id != id) {
            let command = clip(&self.mask(command), KEPT);
            self.signaled.push(Stopped { id, command });
        }
        Ok(())
    }

    fn mask(&self, command: &str) -> String {
        // Values first, exactly as given. Then control characters, which could
        // split a shape or reach a terminal.
        let mut text = self
            .redactor
            .text(command)
            .replace(|c: char| c.is_control(), " ");
        for (shape, replacement) in SHAPES.iter() {
            text = shape.replace_all(&text, replacement.as_str()).into_owned();
        }
        text
    }

    /// Describe what stopped. A signaled process that still runs in this last
    /// snapshot is not counted.
    pub fn finish(mut self, view: &Snapshot) -> Option<Report> {
        self.failure = self.failure.or(view.failure);
        self.signaled.retain(|s| !view.running(s.id));
        Report::from_counts(
            self.signaled.len(),
            most_common(&self.signaled),
            programs(&self.signaled),
            self.failure,
        )
    }
}

impl Report {
    /// The fixture owns this child's handle throughout. It needs no PID
    /// lookup, process snapshot or program name supplied by a provider.
    pub(super) fn stopped_companion() -> Self {
        Self::from_counts(
            1,
            vec![(
                "tico-runner __synthetic background wait-for-completion".to_owned(),
                1,
            )],
            "tico-runner".to_owned(),
            None,
        )
        .expect("a stopped child always has a diagnostic")
    }

    fn from_counts(
        count: usize,
        top: Vec<(String, usize)>,
        programs: String,
        failure: Option<MarkFailure>,
    ) -> Option<Self> {
        let mut diagnostic = json!({});
        let mut text = Vec::new();
        if count != 0 {
            let named: Vec<_> = top
                .iter()
                .map(|(command, n)| match command.as_str() {
                    "" => format!("? ({n})"),
                    command => format!("{command} ({n})"),
                })
                .collect();
            text.push(format!(
                "Turn ended: stopped {count} process{} it left running: {}.",
                if count == 1 { "" } else { "es" },
                named.join("; ")
            ));
            let top: Vec<_> = top
                .into_iter()
                .map(|(command, count)| json!({"command":command,"count":count}))
                .collect();
            diagnostic["leftover_processes"] = json!({"count":count,"top":top});
        }
        if let Some(failure) = failure {
            text.push(format!("Process cleanup incomplete. {}", failure.text()));
        }
        if text.is_empty() {
            return None;
        }
        diagnostic["text"] = json!(text.join(" "));
        Some(Report {
            diagnostic,
            programs,
        })
    }
}

/// A parent cannot have started after its child. If it seems to, the number
/// was used again while the table was being read.
fn parent<'a>(view: &'a Snapshot, row: &Process) -> Option<&'a Process> {
    view.rows
        .get(&row.parent)
        .filter(|up| up.id.pid > 1 && up.id != row.id && up.id.start <= row.id.start)
}

fn most_common(stopped: &[Stopped]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for process in stopped {
        let command = clip(&process.command, SHOWN);
        match counts.iter_mut().find(|(seen, _)| *seen == command) {
            Some((_, n)) => *n += 1,
            None => counts.push((command, 1)),
        }
    }
    // The sort is stable, so equal counts stay in the order they were stopped.
    counts.sort_by_key(|(_, n)| Reverse(*n));
    counts.truncate(NAMED);
    counts
}

fn programs(stopped: &[Stopped]) -> String {
    let mut names = Vec::new();
    for process in stopped {
        let path = process.command.split(' ').next().unwrap_or_default();
        let name = match path.rsplit('/').next() {
            None | Some("") => "?",
            Some(name) => name,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// One line of at most `limit` characters, including the ellipsis.
fn clip(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= limit {
        return line;
    }
    line.chars().take(limit - 1).chain(['…']).collect()
}

/// Text that looks like a credential, whoever it belongs to.
static SHAPES: LazyLock<Vec<(Regex, String)>> = LazyLock::new(|| {
    [
        // The user part of a URL.
        (r"(://)[^\s/@]+@", "${1}M@"),
        (
            concat!(
                r"\b(?:gh[oprsu]_|github_pat_)[\w.-]{16,}",
                r"|\bya29\.[\w.-]{20,}|\b1//0[\w.-]{20,}",
                r"|\bsk-[\w-]{20,}|\bAKIA[0-9A-Z]{16}\b"
            ),
            "M",
        ),
        (
            r"(?i)(\bauthorization\s*:\s*)(?:(?:basic|bearer|token)\s+)?\S+",
            "${1}M",
        ),
        (r"(?i)(\b(?:basic|bearer)\s+)[^\s•]{8,}", "${1}M"),
        // `name=value` and `name: value`, with or without quotes.
        (
            concat!(
                r"(?i)((?:password|passwd|secret|token|credentials?|api[_-]?key)",
                r#"["']?\s*[=:]\s*)(?:"[^"]*"|'[^']*'|\S+)"#
            ),
            "${1}M",
        ),
        // `--name value`
        (
            r"(?i)((?:^|\s)--?[\w-]*(?:password|passwd|secret|token|api[_-]?key)\s+)\S+",
            "${1}M",
        ),
    ]
    .into_iter()
    .map(|(shape, replacement)| {
        let shape = Regex::new(shape).expect("credential shape");
        (shape, replacement.replace('M', MASK))
    })
    .collect()
});
