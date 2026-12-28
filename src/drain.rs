//! The supervisor owns the clocks. A turn and its supervisor agree on the
//! start boundary under a small lock that is never held across an await.
use crate::hub::Burst;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Progress {
    #[default]
    Queued,
    Running,
    CannotResume,
    Returning,
}

#[derive(Default)]
struct State {
    progress: Progress,
    closing: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Gate(Arc<Mutex<State>>);
impl Gate {
    pub fn begin(&self, resumable: bool) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.progress == Progress::Returning {
            return false;
        }
        state.progress = if resumable {
            Progress::Running
        } else {
            Progress::CannotResume
        };
        true
    }
    /// A pending start must resolve. If it was refused after a drain began,
    /// return the claim immediately, even when the supervisor is asleep.
    pub fn refused(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        let returning = state.closing || state.progress == Progress::Returning;
        state.progress = if returning {
            Progress::Returning
        } else {
            Progress::Queued
        };
        returning
    }
    pub fn poll(&self, clock: &Clock, now: Instant) -> Wake {
        let mut state = self.0.lock().unwrap();
        if state.progress == Progress::Returning {
            return Wake::Idle;
        }
        state.closing = clock.closed(now);
        let update = clock.updating.and_then(|start| {
            let default = if state.progress == Progress::CannotResume {
                1200
            } else {
                300
            };
            start.checked_add(Duration::from_secs(clock.update_seconds.unwrap_or(default)))
        });
        let stop = clock.stopping.map(|start| start + Duration::from_secs(300));
        let burst = clock.burst.map(|b| b.cutoff);
        let deadline = [update, stop, burst].into_iter().flatten().min();
        if (state.progress == Progress::Queued && state.closing)
            || deadline.is_some_and(|t| t <= now)
        {
            let safe = state.progress != Progress::CannotResume;
            state.progress = Progress::Returning;
            return Wake::Return { safe };
        }
        deadline.map_or(Wake::Idle, Wake::At)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Wake {
    Idle,
    At(Instant),
    Return { safe: bool },
}

#[derive(Clone, Copy)]
struct Expiry {
    version: u64,
    cutoff: Instant,
    draining: bool,
}

#[derive(Default)]
pub(crate) struct Clock {
    burst: Option<Expiry>,
    updating: Option<Instant>,
    update_seconds: Option<u64>,
    stopping: Option<Instant>,
}
impl Clock {
    pub fn new(update_seconds: Option<u64>) -> Self {
        Self {
            update_seconds,
            ..Default::default()
        }
    }

    pub fn confirm(&mut self, sent: Instant, grant: Burst) {
        let mut cutoff = sent
            .checked_add(Duration::from_secs(grant.run_seconds))
            .unwrap_or(sent);
        if let Some(prior) = &mut self.burst {
            match grant.confirmed_at_ms.cmp(&prior.version) {
                std::cmp::Ordering::Less => return,
                std::cmp::Ordering::Equal => {
                    prior.draining |= grant.draining;
                    return;
                }
                std::cmp::Ordering::Greater => cutoff = cutoff.max(prior.cutoff),
            }
        }
        self.burst = Some(Expiry {
            version: grant.confirmed_at_ms,
            cutoff,
            draining: grant.draining,
        });
    }
    pub fn stop(&mut self, now: Instant) {
        self.stopping.get_or_insert(now);
    }
    pub fn update(&mut self, now: Instant) {
        self.updating.get_or_insert(now);
    }
    pub fn cancel_update(&mut self) {
        self.updating = None;
    }
    pub fn burst_managed(&self) -> bool {
        self.burst.is_some()
    }
    pub fn burst_closed(&self, now: Instant) -> bool {
        self.burst.is_some_and(|b| b.draining || now >= b.cutoff)
    }
    pub fn closed(&self, now: Instant) -> bool {
        self.stopping.is_some() || self.updating.is_some() || self.burst_closed(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn update_override_covers_both_session_types_and_leaves_stop_independent() {
        let now = Instant::now();
        for resumable in [true, false] {
            let mut clock = Clock::new(Some(1));
            clock.stop(now);
            clock.update(now);
            let gate = Gate::default();
            assert!(gate.begin(resumable));
            let due = now + Duration::from_secs(1);
            assert_eq!(gate.poll(&clock, now), Wake::At(due));
            clock.cancel_update();
            assert_eq!(
                gate.poll(&clock, now),
                Wake::At(now + Duration::from_secs(300))
            );
            clock.update(now);
            assert_eq!(gate.poll(&clock, due), Wake::Return { safe: resumable });
        }
    }

    #[test]
    fn stale_shorter_and_duplicate_grants_do_not_move_the_deadline() {
        let now = Instant::now();
        let later = |seconds| now + Duration::from_secs(seconds);
        let mut clock = Clock::default();
        let active = Gate::default();
        assert!(active.begin(true));
        for (at, version, seconds, draining) in [
            (0, 1, 240, false),
            (75, 1, 0, true),
            (75, 2, 30, true),
            (76, 1, 360, false),
        ] {
            clock.confirm(
                later(at),
                Burst {
                    confirmed_at_ms: version,
                    run_seconds: seconds,
                    draining,
                },
            );
        }
        let queued = Gate::default();
        assert_eq!(queued.poll(&clock, later(80)), Wake::Return { safe: true });
        assert!(!queued.begin(true));
        assert_eq!(active.poll(&clock, later(239)), Wake::At(later(240)));
        assert_eq!(active.poll(&clock, later(240)), Wake::Return { safe: true });
        assert_eq!(active.poll(&clock, later(241)), Wake::Idle);
    }
    #[test]
    fn independent_stop_survives_update_failure_and_refused_starts() {
        let now = Instant::now();
        let later = |seconds| now + Duration::from_secs(seconds);
        let mut clock = Clock::default();
        let running = Gate::default();
        let unsafe_turn = Gate::default();
        let refused = Gate::default();
        assert!(running.begin(true) && unsafe_turn.begin(false) && refused.begin(true));
        clock.update(now);
        clock.update(later(100));
        assert!(!refused.refused());
        let pending = Gate::default();
        assert!(pending.begin(true));
        assert_eq!(pending.poll(&clock, now), Wake::At(later(300)));
        assert!(pending.refused());
        assert!(!pending.begin(true));
        assert_eq!(
            refused.poll(&clock, later(100)),
            Wake::Return { safe: true }
        );
        assert_eq!(running.poll(&clock, later(100)), Wake::At(later(300)));
        assert_eq!(unsafe_turn.poll(&clock, later(100)), Wake::At(later(1200)));
        clock.stop(later(150));
        clock.cancel_update();
        assert_eq!(running.poll(&clock, later(151)), Wake::At(later(450)));
        assert_eq!(
            unsafe_turn.poll(&clock, later(450)),
            Wake::Return { safe: false }
        );
    }
}
