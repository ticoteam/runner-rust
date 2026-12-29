//! Ownership of idle children is transferred, never shared with a turn.
mod output;
mod stopping;
use tokio::sync::watch;

pub use output::SessionOutput;
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;

pub const IDLE: Duration = Duration::from_secs(120);
const PIN_LIMIT: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Running,
    Interrupted,
    Ended,
}

#[derive(Debug)]
pub struct Ticket {
    lane: String,
    generation: u64,
}
struct Entry<T> {
    generation: u64,
    parked: Instant,
    pinned: Option<Instant>,
    child: T,
}
pub struct Keeper<T> {
    serial: u64,
    limit: usize,
    entries: HashMap<String, Entry<T>>,
    stops: HashMap<String, Vec<watch::Receiver<bool>>>,
}

impl<T> Default for Keeper<T> {
    fn default() -> Self {
        Self::with_capacity(8)
    }
}

impl<T> Keeper<T> {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            serial: 0,
            limit: capacity.max(8),
            entries: HashMap::new(),
            stops: HashMap::new(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub(crate) fn take_all(&mut self) -> Vec<T> {
        self.entries.drain().map(|(_, entry)| entry.child).collect()
    }

    pub fn take(&mut self, lane: &str) -> Option<T> {
        self.entries.remove(lane).map(|entry| entry.child)
    }

    /// A refused child remains the caller's responsibility. The caller must
    /// observe completion after sending an interrupt before offering it.
    pub fn park(&mut self, lane: &str, child: T, phase: Phase, lost: bool) -> Result<Ticket, T> {
        if lost || phase != Phase::Ended || self.entries.contains_key(lane) {
            return Err(child);
        }
        self.serial += 1;
        let generation = self.serial;
        self.entries.insert(
            lane.into(),
            Entry {
                generation,
                parked: Instant::now(),
                pinned: None,
                child,
            },
        );
        Ok(Ticket {
            lane: lane.into(),
            generation,
        })
    }

    pub fn resolve(&mut self, ticket: Ticket, lost: bool) -> Option<T> {
        if lost
            && self
                .entries
                .get(&ticket.lane)
                .is_some_and(|e| e.generation == ticket.generation)
        {
            return self.take(&ticket.lane);
        }
        None
    }

    pub fn peek(&self, lane: &str) -> Option<&T> {
        self.entries.get(lane).map(|e| &e.child)
    }
}

/// The process owner provides nonblocking probes. The keeper performs no
/// asynchronous work under its caller's lock.
pub trait KeptSession {
    fn idle_limit(&self) -> Duration {
        IDLE
    }
    fn last_attempt(&self) -> &str;
    fn alive(&mut self) -> bool;
    fn busy(&self) -> bool;
    fn park_output(&mut self);
    fn resume_output(&mut self);

    /// Begin cleanup synchronously. Only owners with no outstanding work
    /// after drop may return None.
    fn stop(self) -> Option<watch::Receiver<bool>>
    where
        Self: Sized,
    {
        None
    }
}

impl<T: KeptSession> Entry<T> {
    fn usable(&mut self, now: Instant) -> bool {
        if !self.child.alive() {
            return false;
        }
        if now.duration_since(self.parked) < self.child.idle_limit() {
            return true;
        }
        // Refresh only when a check is due. Frequent heartbeats must never
        // extend a quiet session or move the first pin forward.
        if !self.child.busy() || now.duration_since(*self.pinned.get_or_insert(now)) >= PIN_LIMIT {
            return false;
        }
        self.parked = now;
        true
    }
}

impl<T: KeptSession> Keeper<T> {
    /// Park a finished provider, replacing an older generation for this lane.
    pub fn keep(
        &mut self,
        lane: &str,
        mut child: T,
        phase: Phase,
        lost: bool,
    ) -> Result<Ticket, T> {
        if lost || phase != Phase::Ended || !child.alive() {
            return Err(child);
        }
        self.discard(lane);
        self.prune();
        if self.entries.len() >= self.limit
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| (entry.parked, entry.generation))
                .map(|(lane, _)| lane.clone())
        {
            self.discard(&oldest);
        }
        child.park_output();
        self.park(lane, child, phase, lost)
    }

    /// Check the deadline here too, including while heartbeat delivery stalls.
    pub(crate) fn take_usable(&mut self, lane: &str) -> Option<T> {
        let mut entry = self.entries.remove(lane)?;
        if entry.usable(Instant::now()) {
            return Some(entry.child);
        }
        self.retire(lane, entry.child);
        None
    }

    pub fn resume(&mut self, lane: &str) -> Option<T> {
        let mut child = self.take_usable(lane)?;
        child.resume_output();
        // The idle reader may have retired the session or borrowed stdin
        // for a reply since the first probe. Only hand off an intact pair.
        if child.alive() {
            return Some(child);
        }
        self.retire(lane, child);
        None
    }

    pub fn prune(&mut self) {
        let now = Instant::now();
        self.discard_where(|entry| !entry.usable(now));
        self.stops.retain(|_, stops| {
            stops.retain(|stop| !*stop.borrow());
            !stops.is_empty()
        });
    }

    pub fn working(&mut self) -> Vec<String> {
        self.prune();
        let mut ids: Vec<_> = self
            .entries
            .values()
            .filter(|e| e.child.busy())
            .map(|e| e.child.last_attempt())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// A delayed reply names an attempt, never a lane or a provider thread.
    pub fn end_kept(&mut self, attempts: &[String]) -> usize {
        self.discard_where(|entry| {
            let id = entry.child.last_attempt();
            !id.is_empty() && attempts.iter().any(|attempt| attempt == id)
        })
    }
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub enum Update {
    #[default]
    Idle,
    Waiting,
    Updating,
    Deferred,
}

#[derive(Default)]
pub struct Follower {
    pub state: Update,
    pub launches: u64,
    generation: u64,
}
#[derive(Clone, Copy)]
pub struct Observation {
    generation: u64,
    launches: u64,
    updating: bool,
}

impl Observation {
    /// The launch epoch crosses the updater boundary. Deferral and exit
    /// invalidate observations separately, without counting another launch.
    pub fn launch_epoch(self) -> u64 {
        self.launches
    }

    pub fn verdict(self, behind: bool) -> Update {
        if self.updating {
            Update::Updating
        } else if behind {
            Update::Waiting
        } else {
            Update::Idle
        }
    }
}

impl Follower {
    pub fn observe(&self) -> Observation {
        Observation {
            generation: self.generation,
            launches: self.launches,
            updating: self.state == Update::Updating,
        }
    }
    pub fn decide(&mut self, observation: Observation, behind: bool) {
        if observation.generation == self.generation && self.state != Update::Updating {
            self.state = observation.verdict(behind);
        }
    }
    pub fn defer(&mut self, observation: Observation) {
        if observation.generation == self.generation && self.state == Update::Waiting {
            self.state = Update::Deferred;
            self.generation += 1;
        }
    }
    /// The only launch in this experiment is a message to a loopback simulator.
    pub fn allow_claim(&mut self, busy: bool) -> bool {
        if self.state == Update::Waiting && !busy {
            self.state = Update::Updating;
            self.generation += 1;
            self.launches += 1;
        }
        matches!(self.state, Update::Idle | Update::Deferred)
    }
    pub fn finished(&mut self, success: bool) {
        if self.state == Update::Updating {
            self.generation += 1;
            self.state = if success {
                Update::Idle
            } else {
                Update::Deferred
            };
        }
    }
}
