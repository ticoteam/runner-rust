//! Keep both deadlines after each empty reply. A change in transport can
//! select the other deadline without resetting either polling history.
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

const BACKUP: Duration = Duration::from_secs(300);
pub(super) const MAINTENANCE: Duration = Duration::from_secs(15);

pub(super) struct Polling {
    pub live: bool,
    claimed: bool,
    grace: Option<Instant>,
    fallback: Instant,
    backstop: Instant,
    delay: Duration,
    hint: Option<(Instant, Duration)>,
    synced: Option<Instant>,
    last: Option<(Instant, Value)>,
}

impl Polling {
    pub fn new(now: Instant) -> Self {
        Self {
            live: false,
            claimed: false,
            grace: None,
            fallback: now,
            backstop: now,
            delay: Duration::from_millis(250),
            hint: None,
            synced: None,
            last: None,
        }
    }

    pub fn dropped(&mut self, now: Instant, jitter: f64) {
        if self.live {
            self.live = false;
            self.grace = Some(now + Duration::from_secs_f64(5. + jitter * 10.));
        }
    }

    pub fn ready(&mut self) {
        self.live = true;
        self.grace = None;
    }

    pub fn wake(&mut self, now: Instant) {
        self.fallback = now;
        self.backstop = now;
    }

    pub fn hinted(&mut self, now: Instant) {
        self.wake(now);
        if self.live || self.grace.is_some_and(|until| until > now) {
            self.hint = Some((now + Duration::from_secs(150), Duration::from_secs(2)));
        }
    }

    // The supervisor uses a biased select so completions and maintenance
    // run before claims. Give a queued notice one turn between successful
    // claims, without letting a stream of notices block admission.
    pub fn can_ask(&self, pending: bool, available: bool, queued: bool) -> bool {
        pending || (available && !(self.claimed && queued))
    }

    pub fn received_notice(&mut self) {
        self.claimed = false;
    }

    pub fn answered(&mut self, now: Instant, got: bool) {
        self.claimed = got;
        if got {
            self.delay = Duration::from_millis(250);
            self.wake(now);
            return;
        }
        self.delay = (self.delay * 2).min(Duration::from_secs(2));
        self.fallback = now + self.delay;
        self.backstop = now + BACKUP;
        if let Some((until, wait)) = &mut self.hint
            && now < *until
        {
            self.backstop = now + *wait;
            *wait = (*wait * 2).min(Duration::from_secs(60));
        }
    }

    pub fn next(&self, pending: bool) -> Instant {
        if pending {
            // A lost reply may represent a lease. A live stream must never
            // move its replay beyond the existing lease window.
            return self.fallback;
        }
        if self.live {
            return self.backstop;
        }
        match self.grace {
            Some(end) => self.backstop.min(end.max(self.fallback)),
            None => self.fallback,
        }
    }

    pub fn sync_due(&self, now: Instant) -> bool {
        let interval = if self.live || self.grace.is_some_and(|until| until > now) {
            BACKUP
        } else {
            MAINTENANCE
        };
        self.synced
            .is_none_or(|at| now.duration_since(at) >= interval)
    }

    pub fn synced(&mut self, now: Instant) {
        self.synced = Some(now);
    }

    pub fn should_post(&self, now: Instant, forced: bool, body: &Value) -> bool {
        let Some((at, previous)) = &self.last else {
            return true;
        };
        !self.live
            || forced
            || now.duration_since(*at) >= Duration::from_secs(60)
            || body["agent_instructions"]
                .as_object()
                .is_some_and(|m| !m.is_empty())
            || *previous != stable(body.clone())
    }

    pub fn posted(&mut self, now: Instant, body: Value) {
        self.last = Some((now, stable(body)));
    }
}

fn stable(mut value: Value) -> Value {
    fn normalize(row: &mut Value) {
        match row {
            Value::Object(map) => {
                map.retain(|key, child| {
                    if matches!(
                        key.as_str(),
                        "free_bytes" | "checked_at" | "reported_at" | "at" | "mono" | "server_time"
                    ) {
                        return false;
                    }
                    normalize(child);
                    true
                });
            }
            Value::Array(items) => items.iter_mut().for_each(normalize),
            _ => (),
        }
    }
    if let Some(body) = value.as_object_mut() {
        body.remove("agent_instructions");
    }
    normalize(&mut value);
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn grace_ends_at_the_fallback_deadline_and_replay_is_independent() {
        let start = Instant::now();
        let mut polls = Polling::new(start);
        let mut now = start;
        for ms in [500, 1000, 2000, 2000] {
            polls.answered(now, false);
            now += Duration::from_millis(ms);
            assert_eq!(polls.next(false), now);
        }
        polls.ready();
        polls.hinted(now);
        for seconds in [2, 4, 8, 16, 32, 60, 60, 300] {
            polls.answered(now, false);
            assert_eq!(polls.next(true), now + Duration::from_secs(2));
            now += Duration::from_secs(seconds);
            assert_eq!(polls.next(false), now);
        }
        polls.answered(now, false);
        polls.dropped(now, 0.5);
        assert_eq!(polls.next(false), now + Duration::from_secs(10));
        polls.ready();
        assert_eq!(polls.next(false), now + BACKUP);
        polls.answered(now, true);
        assert_eq!(polls.next(false), now);
    }

    #[test]
    fn queued_notices_and_full_claims_alternate_without_idle_delay() {
        let start = Instant::now();
        let mut polls = Polling::new(start);
        polls.ready();
        for now in [start, start + Duration::from_secs(1)] {
            assert!(polls.can_ask(false, true, true));
            polls.answered(now, true);
            assert!(!polls.can_ask(false, true, true));
            assert!(polls.can_ask(false, true, false));
            assert!(polls.can_ask(true, false, true));
            polls.received_notice();
            assert!(!polls.can_ask(false, false, true));
            assert!(polls.can_ask(false, true, true));
            assert_eq!(polls.next(false), now);
        }

        let empty = start + Duration::from_secs(1);
        polls.answered(empty, false);
        assert_eq!(polls.next(false), empty + BACKUP);
        // A completed turn wakes admission even on the live stream.
        let finished = start + Duration::from_secs(2);
        polls.wake(finished);
        assert_eq!(polls.next(false), finished);
    }

    #[test]
    fn stable_heartbeat_ignores_clock_and_space_samples_but_keeps_array_order() {
        let mut body = json!({
            "server_time":123,
            "storage":{"free_bytes":45,"total_bytes":90,"at":99},
            "runtimes":[{"name":"pi","checked_at":10},{"name":"codex","mono":2}],
            "reported_at":11,
            "capacity":3,
        });
        let normalized = stable(body.clone());
        assert_eq!(
            normalized.to_string(),
            r#"{"capacity":3,"runtimes":[{"name":"pi"},{"name":"codex"}],"storage":{"total_bytes":90}}"#
        );
        body["runtimes"].as_array_mut().unwrap().reverse();
        assert_ne!(stable(body), normalized);
    }

    #[test]
    fn quiet_live_checks_still_send_changes_forced_and_periodic_beats() {
        let now = Instant::now();
        let mut polls = Polling::new(now);
        let body = json!({"runtimes":[{"ready":true,"checked_at":10}]});
        polls.ready();
        polls.synced(now);
        polls.posted(now, body.clone());
        assert!(!polls.sync_due(now + MAINTENANCE));
        assert!(polls.sync_due(now + BACKUP));
        let mut changed = body.clone();
        changed["runtimes"][0]["checked_at"] = json!(12);
        assert!(!polls.should_post(now + MAINTENANCE, false, &changed));
        changed["runtimes"][0]["ready"] = json!(false);
        assert!(polls.should_post(now + MAINTENANCE, false, &changed));
        assert!(polls.should_post(now, true, &body));
        assert!(polls.should_post(now + Duration::from_secs(60), false, &body));
        polls.dropped(now, 0.);
        assert!(polls.should_post(now, false, &body));
        assert!(polls.sync_due(now + MAINTENANCE));
    }
}
