//! A failed cleanup can be expensive. A fresh request gets one immediate
//! attempt at preservation, even during the previous request's delay.
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::Instant;

const INITIAL: Duration = Duration::from_secs(300);
const MAX: Duration = Duration::from_secs(6 * 60 * 60);

struct Failure {
    generation: Option<String>,
    delay: Duration,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct CleanupRetries(HashMap<String, Failure>);

impl CleanupRetries {
    pub(super) fn retain_listed(&mut self, listing: &Value) {
        if self.0.is_empty() {
            return;
        }
        if let Some(rows) = listing["worktrees"].as_array() {
            let ids: HashSet<_> = rows.iter().filter_map(|row| row["id"].as_str()).collect();
            self.0.retain(|id, _| ids.contains(id.as_str()));
        }
    }

    pub(super) fn waiting(&self, link: &str, request: Option<&str>) -> bool {
        self.0.get(link).is_some_and(|last| {
            (request.is_none() || request == last.generation.as_deref())
                && Instant::now() < last.until
        })
    }

    pub(super) fn failed(&mut self, link: &str, request: Option<&str>) {
        let mut generation = request.map(str::to_owned);
        let mut delay = INITIAL;
        if let Some(last) = self.0.remove(link)
            && (request.is_none() || request == last.generation.as_deref())
        {
            // An ordinary retry must not make the same explicit request new.
            generation = last.generation;
            delay = (last.delay * 2).min(MAX);
        }
        self.0.insert(
            link.to_owned(),
            Failure {
                generation,
                delay,
                until: Instant::now() + delay,
            },
        );
    }

    pub(super) fn clear(&mut self, link: &str) {
        self.0.remove(link);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn retry_is_per_link_and_caps_at_six_hours() {
        let mut retries = CleanupRetries::default();
        let first = Some("first");
        for seconds in [300, 600, 1200, 2400, 4800, 9600, 19200, 21600, 21600] {
            retries.failed("a", if seconds == 300 { first } else { None });
            assert!(!retries.waiting("b", first));
            advance(Duration::from_secs(seconds - 1)).await;
            assert!(retries.waiting("a", first));
            assert!(retries.waiting("a", None));
            assert!(!retries.waiting("a", Some("second")));
            advance(Duration::from_secs(1)).await;
            assert!(!retries.waiting("a", first));
        }
        retries.failed("a", Some("second"));
        advance(INITIAL).await;
        assert!(!retries.waiting("a", None));
        retries.failed("a", None);
        retries.failed("b", None);
        retries.retain_listed(&json!({"worktrees":[{"id":"b"}]}));
        assert!(!retries.waiting("a", None));
        assert!(retries.waiting("b", None));
        retries.clear("b");
        assert!(!retries.waiting("b", None));
    }
}
