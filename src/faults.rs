//! Volatile, per-run panic notices. The standalone CLI owns hook registration.
use crate::hub::Hub;
use serde::Serialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    panic::PanicHookInfo,
    sync::{Arc, Mutex, TryLockError},
    time::{Duration, Instant},
};

#[derive(Clone, Default, Eq, PartialEq, Ord, PartialOrd, Serialize)]
struct Site {
    file: String,
    line: u32,
}

impl Site {
    fn from_location(file: &str, line: u32) -> Self {
        let file = file.strip_prefix("runner-rs/").unwrap_or(file);
        let Some(module) = file
            .strip_prefix("src/")
            .and_then(|s| s.strip_suffix(".rs"))
        else {
            return Self::default();
        };
        if module.split('/').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }) {
            return Self::default();
        }
        Self {
            file: file.into(),
            line,
        }
    }
}

#[derive(Default)]
struct Log {
    last: BTreeMap<Site, Instant>,
    batch: Vec<Site>,
}

#[derive(Clone, Default)]
pub struct Faults(Arc<Mutex<Log>>);

impl Faults {
    pub fn capture(&self, info: &PanicHookInfo<'_>) {
        if let Some(at) = info.location() {
            self.record(Site::from_location(at.file(), at.line()), Instant::now());
        }
    }

    fn record(&self, site: Site, now: Instant) {
        // A panic may occur while this very thread is draining the batch.
        let mut log = match self.0.try_lock() {
            Ok(log) => log,
            Err(TryLockError::WouldBlock) => return,
            Err(TryLockError::Poisoned(err)) => err.into_inner(),
        };
        if log.batch.len() >= 5 {
            return;
        }
        log.last
            .retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(3600));
        if let Entry::Vacant(slot) = log.last.entry(site.clone()) {
            slot.insert(now);
            log.batch.push(site);
        }
    }

    fn drain(&self) -> Vec<Site> {
        let mut log = self.0.lock().unwrap_or_else(|err| err.into_inner());
        std::mem::take(&mut log.batch)
    }

    pub(crate) async fn report(&self, hub: &Hub) {
        let batch = self.drain();
        if batch.is_empty() {
            return;
        }
        // A refusal (including an old hub's 404) consumes this batch.
        let body = json!({"version":"dev","panics":batch});
        let _ = hub.post("runners/errors", &body, "").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_modules_only_and_a_single_anonymous_site() {
        let faults = Faults::default();
        let now = Instant::now();
        for file in [
            "src/main.rs",
            "runner-rs/src/jobs/test_1.rs",
            "registry/src/example.rs",
            "/fixture/src/example.rs",
            "src/../example.rs",
            "src/.hidden/example.rs",
            "src//example.rs",
            "src/example.json",
            r"src/..\example.rs",
        ] {
            faults.record(Site::from_location(file, 5), now);
        }
        assert_eq!(
            json!(faults.drain()),
            json!([
                {"file":"src/main.rs","line":5},
                {"file":"src/jobs/test_1.rs","line":5},
                {"file":"","line":0}
            ])
        );
    }

    #[test]
    fn overflow_does_not_silence_the_next_batch_or_extend_the_hour() {
        let faults = Faults::default();
        let now = Instant::now();
        let record = |line, seconds| {
            faults.record(
                Site::from_location("src/main.rs", line),
                now + Duration::from_secs(seconds),
            );
        };
        for line in [1, 2, 1, 3, 4, 5, 6] {
            record(line, 0);
        }
        let lines = || faults.drain().iter().map(|s| s.line).collect::<Vec<_>>();
        assert_eq!(lines(), [1, 2, 3, 4, 5]);
        record(6, 1);
        record(1, 3599);
        assert_eq!(lines(), [6]);
        record(1, 3600);
        record(6, 3600);
        assert_eq!(lines(), [1]);
        assert!(lines().is_empty());
    }

    #[test]
    fn busy_recorder_drops_without_suppressing_a_later_panic() {
        let faults = Faults::default();
        let now = Instant::now();
        let held = faults.0.lock().unwrap();
        faults.record(Site::default(), now);
        drop(held);
        assert!(faults.drain().is_empty());
        faults.record(Site::default(), now);
        assert_eq!(faults.drain().len(), 1);
        assert!(Faults::default().drain().is_empty());
    }
}
