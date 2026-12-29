//! The line for a repository's checkout within one engine. People go first,
//! then everyone else, each in order of arrival. The file lock remains the
//! only thing that grants access. Maintenance does not join the line.
use super::{ResourceLock, lock};
use anyhow::{Error, Result};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs::TryLockError,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::OwnedMutexGuard;

pub(super) fn person(attempt: &Value) -> bool {
    attempt["message"]["from_actor"]
        .as_str()
        .is_some_and(|actor| actor.starts_with("human:"))
}

/// What a waiting turn keeps between two tries at its checkout.
pub(super) struct Waiting {
    pub person: bool,
    pub seat: Option<Seat>,
    pub permit: Option<OwnedMutexGuard<()>>,
}

/// Sorts people (false) ahead of others (true), then by arrival.
type Order = (bool, u64);

#[derive(Default)]
struct Queue {
    arrivals: u64,
    seats: HashMap<String, BTreeSet<Order>>,
}

#[derive(Clone, Default)]
pub(super) struct Line(Arc<Mutex<Queue>>);

/// A place in line, given up when dropped.
pub(super) struct Seat {
    line: Line,
    repo: String,
    order: Order,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut queue = self.line.0.lock().unwrap();
        if let Some(seats) = queue.seats.get_mut(&self.repo) {
            seats.remove(&self.order);
            if seats.is_empty() {
                queue.seats.remove(&self.repo);
            }
        }
    }
}

impl Line {
    pub fn join(&self, repo: &str, person: bool) -> Seat {
        let mut queue = self.0.lock().unwrap();
        queue.arrivals += 1;
        let order = (!person, queue.arrivals);
        queue
            .seats
            .entry(repo.to_owned())
            .or_default()
            .insert(order);
        Seat {
            line: self.clone(),
            repo: repo.to_owned(),
            order,
        }
    }

    /// Try the lock once. A caller without a seat gives way to people only.
    /// Checking the line and taking the lock is one step, so nobody who joins
    /// meanwhile can be passed.
    pub fn enter(&self, root: &Path, repo: &str, seat: Option<&Seat>) -> Result<ResourceLock> {
        let queue = self.0.lock().unwrap();
        let first = queue.seats.get(repo).and_then(BTreeSet::first);
        let clear = match seat {
            Some(seat) => first == Some(&seat.order),
            None => first.is_none_or(|(other, _)| *other),
        };
        if !clear {
            return Err(Error::new(TryLockError::WouldBlock).context("resource busy"));
        }
        lock(root, &format!("repository:{repo}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        jobs::{Checkout, Checkouts, Jobs},
        turn::Control,
    };
    use anyhow::Context;
    use serde_json::json;
    use std::time::Duration;
    use tokio::{sync::watch, task::JoinHandle, time::sleep};

    const REPO: &str = "acme/demo";
    type Placed = JoinHandle<Result<Option<Checkout>>>;

    struct Rig {
        _dir: tempfile::TempDir,
        jobs: Jobs,
        turns: Arc<Checkouts>,
    }

    impl Rig {
        async fn new() -> Result<Self> {
            let dir = tempfile::tempdir()?;
            let jobs = Jobs::new(dir.path())?;
            let row = json!({"repo":REPO,"files":{"note":"one"}});
            for op in ["seed", "sync"] {
                jobs.worktree(op, &row).await?;
            }
            Ok(Self {
                _dir: dir,
                jobs,
                turns: Arc::default(),
            })
        }

        fn wait(&self, from: &str, stop: &watch::Sender<Control>) -> Placed {
            let (turns, stop) = (self.turns.clone(), stop.subscribe());
            let root = self._dir.path().to_owned();
            let row = claim(from);
            tokio::spawn(async move { turns.wait(&root, &row, stop).await })
        }

        fn seats(&self) -> usize {
            let queue = self.turns.1.0.lock().unwrap();
            queue.seats.get(REPO).map_or(0, BTreeSet::len)
        }

        async fn joined(&self, count: usize) -> Result<()> {
            tokio::time::timeout(Duration::from_secs(10), async {
                while self.seats() != count {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .with_context(|| format!("expected {count} waiting turns"))
        }
    }

    fn claim(from: &str) -> Value {
        json!({"id":from,"bot":"demo","generation":1,"config":{"repo":REPO},
            "message":{"from_actor":from}})
    }

    #[tokio::test]
    async fn people_take_the_checkout_before_a_routine_already_waiting() -> Result<()> {
        let rig = Rig::new().await?;
        let running = rig
            .turns
            .prepare(rig._dir.path(), &claim("bot:running"))
            .await?
            .context("missing checkout")?;
        let stop = watch::Sender::new(Control::Run);
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut turns = Vec::new();
        for (n, from) in ["bot:routine", "human:first", "human:second"]
            .into_iter()
            .enumerate()
        {
            let (placed, order) = (rig.wait(from, &stop), order.clone());
            turns.push(tokio::spawn(async move {
                let checkout = placed.await??.context("missing checkout")?;
                order.lock().unwrap().push(from);
                sleep(Duration::from_millis(50)).await;
                drop(checkout);
                Ok::<_, Error>(())
            }));
            rig.joined(n + 1).await?;
        }
        drop(running);
        // Free, but promised to a person. No await since the release, so on
        // this single thread nobody has taken it yet.
        assert!(rig.turns.1.enter(&rig.jobs.root, REPO, None).is_err());
        for turn in turns {
            turn.await??;
        }
        assert_eq!(
            *order.lock().unwrap(),
            ["human:first", "human:second", "bot:routine"]
        );
        assert_eq!(rig.seats(), 0);
        drop(rig.turns.1.enter(&rig.jobs.root, REPO, None)?);
        Ok(())
    }

    #[tokio::test]
    async fn a_stopped_person_leaves_the_line_to_the_routine() -> Result<()> {
        let rig = Rig::new().await?;
        let running = lock(&rig.jobs.root, &format!("repository:{REPO}"))?;
        let run = watch::Sender::new(Control::Run);
        let stop = watch::Sender::new(Control::Run);
        let routine = rig.wait("bot:routine", &run);
        rig.joined(1).await?;
        let person = rig.wait("human:first", &stop);
        rig.joined(2).await?;
        stop.send_replace(Control::Stop("paused".into()));
        assert!(person.await??.is_none());
        assert_eq!(rig.seats(), 1);
        drop(running);
        assert!(routine.await??.is_some());
        assert_eq!(rig.seats(), 0);
        Ok(())
    }
}
