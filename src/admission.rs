//! The server can grant leases before a local execution slot opens. Waiters
//! still renew their leases. A capacity change never evicts a running turn.
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Default)]
struct Counts {
    limit: usize,
    total: usize,
    routines: usize,
}
#[derive(Clone, Default)]
pub struct Slots(Arc<(Mutex<Counts>, Notify)>);
pub struct Permit(Slots, bool);
impl Drop for Permit {
    fn drop(&mut self) {
        let (state, changed) = &*self.0.0;
        let mut counts = state.lock().unwrap();
        counts.total -= 1;
        counts.routines -= usize::from(self.1);
        changed.notify_waiters();
    }
}
impl Slots {
    pub fn set(&self, limit: usize) {
        self.0.0.lock().unwrap().limit = limit.min(256);
        self.0.1.notify_waiters();
    }
    fn reserve(&self, routine: bool) -> Option<Permit> {
        let mut counts = self.0.0.lock().unwrap();
        let routines = counts.limit.saturating_sub(1).max(1);
        if counts.total >= counts.limit || (routine && counts.routines >= routines) {
            return None;
        }
        counts.total += 1;
        counts.routines += usize::from(routine);
        Some(Permit(self.clone(), routine))
    }
    pub async fn acquire(&self, routine: bool) -> Permit {
        loop {
            let wait = self.0.1.notified();
            if let Some(p) = self.reserve(routine) {
                return p;
            }
            wait.await;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn human_slot_pause_and_resize() {
        let slots = Slots::default();
        assert!(slots.reserve(false).is_none());
        slots.set(2);
        let routine = slots.reserve(true).unwrap();
        assert!(slots.reserve(true).is_none());
        let human = slots.reserve(false).unwrap();
        slots.set(1);
        drop(routine);
        assert!(slots.reserve(false).is_none());
        drop(human);
        assert!(slots.reserve(true).is_some());
        slots.set(500);
        let held = (0..256)
            .map(|_| slots.reserve(false).unwrap())
            .collect::<Vec<_>>();
        assert!(slots.reserve(false).is_none());
        drop(held);
    }
}
