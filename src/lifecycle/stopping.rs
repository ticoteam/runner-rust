//! An empty slot can still have a writer. Keep each generation's stop
//! confirmation until it succeeds, even if the next attempt is cancelled.
use super::{Entry, Keeper, KeptSession};
use std::{io, sync::Mutex, time::Duration};
use tokio::sync::watch;

impl<T: KeptSession> Keeper<T> {
    pub(crate) fn track(&mut self, lane: &str, stop: watch::Receiver<bool>) {
        self.stops.entry(lane.to_owned()).or_default().push(stop);
    }

    pub(crate) fn retire(&mut self, lane: &str, child: T) {
        if let Some(stop) = child.stop() {
            self.track(lane, stop);
        }
    }

    pub(crate) fn discard(&mut self, lane: &str) {
        if let Some(child) = self.take(lane) {
            self.retire(lane, child);
        }
    }

    pub(super) fn discard_where(&mut self, mut remove: impl FnMut(&mut Entry<T>) -> bool) -> usize {
        let mut count = 0;
        for (lane, entry) in self.entries.extract_if(|_, entry| remove(entry)) {
            if let Some(stop) = entry.child.stop() {
                self.stops.entry(lane).or_default().push(stop);
            }
            count += 1;
        }
        count
    }

    pub fn reap(&mut self, ttl: Duration, keep: impl Fn(&T) -> bool) {
        self.discard_where(|entry| entry.parked.elapsed() >= ttl || !keep(&entry.child));
    }

    pub(crate) fn outstanding(&self) -> impl Iterator<Item = watch::Receiver<bool>> + '_ {
        self.stops
            .values()
            .flatten()
            .filter(|r| !*r.borrow())
            .cloned()
    }

    fn pending(&mut self, lane: &str) -> Option<watch::Receiver<bool>> {
        let stops = self.stops.get_mut(lane)?;
        stops.retain(|stop| !*stop.borrow());
        let first = stops.first().cloned();
        if first.is_none() {
            self.stops.remove(lane);
        }
        first
    }

    /// Begin a cold replacement of a child already taken from this lane.
    /// Register before waiting so a cancelled turn cannot lose the stop.
    pub async fn release(pool: &Mutex<Self>, lane: &str, child: T) -> io::Result<()> {
        let mut stopped = {
            let mut pool = pool
                .lock()
                .map_err(|_| io::Error::other("session pool lock poisoned"))?;
            let Some(stopped) = child.stop() else {
                return Ok(());
            };
            pool.track(lane, stopped.clone());
            stopped
        };
        stopped
            .wait_for(|done| *done)
            .await
            .map_err(|_| io::Error::other("unconfirmed provider exit"))?;
        Ok(())
    }

    /// The caller holds the turn's admission across acquisition and launch.
    /// Codex settles parked output separately and passes resume=false.
    pub async fn acquire(pool: &Mutex<Self>, lane: &str, resume: bool) -> io::Result<Option<T>> {
        loop {
            let mut stop = {
                let mut keeper = pool
                    .lock()
                    .map_err(|_| io::Error::other("session pool lock poisoned"))?;
                if let Some(stop) = keeper.pending(lane) {
                    stop
                } else {
                    let child = if resume {
                        keeper.resume(lane)
                    } else {
                        keeper.take_usable(lane)
                    };
                    // Either probe can retire another generation.
                    if child.is_some() || !keeper.stops.contains_key(lane) {
                        return Ok(child);
                    }
                    continue;
                }
            };
            stop.wait_for(|done| *done)
                .await
                .map_err(|_| io::Error::other("unconfirmed provider exit"))?;
        }
    }
}
