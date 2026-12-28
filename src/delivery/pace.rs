use super::{LIMIT, Row};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

#[derive(Default)]
struct Load {
    active: usize,
    latency: Duration,
}

#[derive(Clone, Default)]
pub(super) struct Meter {
    load: Arc<Mutex<Load>>,
    pub fixed: bool,
}

impl Meter {
    pub fn active(&self) -> usize {
        self.load.lock().unwrap().active
    }

    pub fn window(&self) -> Duration {
        let floor = Duration::from_millis(50);
        if self.fixed {
            return floor;
        }
        let load = self.load.lock().unwrap();
        (floor * load.active.min(20) as u32)
            .max(load.latency.saturating_mul(4))
            .clamp(floor, Duration::from_secs(1))
    }

    pub fn sample(&self, elapsed: Duration) {
        let mut load = self.load.lock().unwrap();
        load.latency = if load.latency.is_zero() {
            elapsed
        } else {
            (load.latency * 3 + elapsed) / 4
        };
    }

    pub fn track(&self) -> Clock {
        Clock {
            meter: self.clone(),
            counted: false,
            last: None,
        }
    }
}

pub(super) struct Clock {
    meter: Meter,
    counted: bool,
    last: Option<Instant>,
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.count(false);
    }
}

impl Clock {
    fn count(&mut self, active: bool) {
        if active != self.counted {
            let mut load = self.meter.load.lock().unwrap();
            if active {
                load.active += 1;
            } else {
                load.active -= 1;
            }
            self.counted = active;
        }
    }

    pub fn posted(&mut self) {
        self.last = Some(Instant::now());
    }

    pub fn idle_until(&mut self, now: Instant) -> Option<Instant> {
        let until = self
            .last
            .map(|t| t + Duration::from_secs(1))
            .filter(|t| *t > now);
        self.count(until.is_some());
        until
    }

    pub fn due(&mut self, q: &VecDeque<Pending>, shown: bool, now: Instant) -> Instant {
        self.count(true);
        let Some(last) = self.last else {
            return now;
        };
        let paced = last + self.meter.window();
        if self.meter.fixed {
            return paced;
        }
        if q.len() >= LIMIT
            || q.iter().any(|p| {
                !matches!(p.row.kind.as_str(), "delta" | "tokens")
                    || (!shown && p.row.visible())
                    || (p.row.kind == "delta" && p.row.payload["voice_turn"].is_string())
            })
            || q.iter().map(|p| p.bytes).sum::<usize>() >= 65536
        {
            return now;
        }
        paced.min(q[0].written + Duration::from_secs(1))
    }
}

pub(super) struct Pending {
    pub row: Row,
    pub(super) written: Instant,
    bytes: usize,
}

impl Pending {
    pub fn new(row: Row, written: Instant) -> Self {
        let bytes = serde_json::to_vec(&row.payload).unwrap().len();
        Self {
            row,
            written,
            bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn later_voice_deltas_do_not_wait_for_the_adaptive_window() {
        let mut clock = Meter::default().track();
        let now = Instant::now();
        clock.posted();
        let mut queue = VecDeque::from([Pending::new(
            Row {
                seq: 2,
                kind: "delta".into(),
                payload: json!({"text":"next"}),
            },
            now,
        )]);
        assert!(clock.due(&queue, true, now) > now);
        queue[0].row.payload["voice_turn"] = json!("question");
        assert_eq!(clock.due(&queue, true, now), now);
    }

    #[test]
    fn limits_latency_load_idle_and_urgent_deadlines() {
        let m = Meter::default();
        let mut turns: Vec<_> = (0..30).map(|_| m.track()).collect();
        let time = Instant::now();
        let mut q = VecDeque::from([Pending::new(
            Row {
                seq: 1,
                kind: "delta".into(),
                payload: json!({"text":"x"}),
            },
            time,
        )]);
        for clock in &mut turns {
            assert_eq!(clock.due(&q, false, time), time);
            clock.posted();
        }
        assert_eq!(m.window(), Duration::from_secs(1));
        let c = &mut turns[0];
        assert_eq!(c.due(&q, false, time), time);
        assert_eq!(c.due(&q, true, time), time + Duration::from_secs(1));
        q[0].bytes = 65536;
        assert_eq!(c.due(&q, true, time), time);
        q[0].bytes = 10;
        q[0].row.kind = "tool".into();
        assert_eq!(c.due(&q, true, time), time);
        q[0].row.kind = "tokens".into();
        assert_eq!(c.due(&q, true, time), time + Duration::from_secs(1));
        let expiry = c.idle_until(time).unwrap();
        assert_eq!(c.idle_until(expiry), None);
        assert_eq!(m.active(), 29);
        turns.truncate(11);
        assert_eq!(m.window(), Duration::from_millis(500));
        drop(turns);
        assert_eq!(m.active(), 0);
        assert_eq!(m.window(), Duration::from_millis(50));
        m.sample(Duration::from_millis(200));
        m.sample(Duration::ZERO);
        assert_eq!(m.window(), Duration::from_millis(600));
    }
}
