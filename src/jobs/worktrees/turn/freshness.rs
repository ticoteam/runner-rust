use super::{Checkouts, Fetch, Jobs, Repository, ResourceLock, identity, lock};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::Instant;

#[cfg(test)]
mod tests;

pub(super) fn enabled(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        Value::Array(values) => !values.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
    }
}

pub(super) fn shared(config: &Value) -> bool {
    enabled(&config["shared"]) || enabled(&config["shared_from"])
}

pub(super) fn chat(attempt: &Value) -> bool {
    attempt["message"]["from_actor"]
        .as_str()
        .is_some_and(|actor| actor.starts_with("human:"))
        && !enabled(&attempt["task"]["id"])
        && !enabled(&attempt["task_id"])
        && !enabled(&attempt["config"]["memory_pass"])
        && !attempt["make_page"]["task"].is_object()
        && !attempt["lane"]
            .as_str()
            .is_some_and(|lane| lane.starts_with("task:") || lane.starts_with("entity:"))
}

// The sealed fixture has exactly one possible remote branch. Placements
// sharing its Git directory share one history, even across bot names.
#[derive(Default)]
pub(super) struct History {
    last: Option<Instant>,
    attempts: HashMap<String, Instant>,
    pub(super) version: u64,
    pub(super) active: Weak<ResourceLock>,
    running: bool,
}

impl History {
    pub(super) fn plan(&self, placed: bool, id: &str, chat: bool) -> (Fetch, u64) {
        let plan = if !placed {
            Fetch::Foreground
        } else if self
            .attempts
            .get(id)
            .is_some_and(|at| at.elapsed() < Duration::from_secs(15))
        {
            Fetch::SameAttempt
        } else if chat
            && self
                .last
                .is_some_and(|at| at.elapsed() < Duration::from_secs(300))
        {
            Fetch::Chat
        } else {
            Fetch::Foreground
        };
        (plan, self.version)
    }

    pub(super) fn record(&mut self, id: &str, began: Instant) {
        self.attempts
            .retain(|_, at| at.elapsed() < Duration::from_secs(15));
        self.attempts.insert(id.to_owned(), began);
        self.last = Some(began);
    }

    pub(super) fn invalidate(&mut self) {
        self.last = None;
        self.attempts.clear();
        self.version += 1;
    }
}

impl Checkouts {
    // A push can only name a bot whose placement we know, never a path.
    // Forget freshness before any fallible operation. If the repository is
    // busy with maintenance, the next chat will fetch in the foreground.
    pub(crate) fn pushed(&self, root: &Path, bots: &[Value]) {
        let mut seen = HashSet::new();
        for bot in bots.iter().filter_map(Value::as_str) {
            let (name, base, history) = {
                let placements = self.0.lock().unwrap();
                let Some(p) = placements.get(bot) else {
                    continue;
                };
                if p.shared || !seen.insert(p.base.clone()) {
                    continue;
                }
                (p.repo.clone(), p.base.clone(), p.history.clone())
            };
            let active = {
                let mut state = history.lock().unwrap();
                state.invalidate();
                if state.running {
                    continue;
                }
                state.active.upgrade()
            };
            let Ok(jobs) = Jobs::new(root) else {
                continue;
            };
            let Some(guard) = active.or_else(|| {
                lock(&jobs.root, &format!("repository:{name}"))
                    .ok()
                    .map(Arc::new)
            }) else {
                continue;
            };
            let Ok(repo) = Repository::new(&jobs.root, &name) else {
                continue;
            };
            if identity(&repo.base.join(".git")).ok() == Some(base) {
                schedule(repo, history, guard);
            }
        }
    }
}

pub(super) fn schedule(repo: Repository, history: Arc<Mutex<History>>, guard: Arc<ResourceLock>) {
    {
        let mut state = history.lock().unwrap();
        if state.running {
            return;
        }
        state.running = true;
    }
    tokio::spawn(async move {
        // Keep maintenance out until the last write, including a fetch
        // repeated because a newer push arrived during the previous one.
        let _guard = guard;
        loop {
            let version = history.lock().unwrap().version;
            let began = Instant::now();
            let success = repo.prefetch().await.is_ok();
            let mut state = history.lock().unwrap();
            if success && state.version != version {
                continue;
            }
            state.running = false;
            state.last = success.then_some(began);
            break;
        }
    });
}
