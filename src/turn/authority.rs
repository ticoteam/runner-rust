//! Lease expiry can race the final read of an already-started model.
//! A rejected upload always fences the writer, even during that read.
use super::Control;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{Notify, watch};

pub(super) struct Authority {
    pub signal: watch::Sender<Control>,
    pub refused: Arc<Notify>,
    readable: AtomicBool,
    deadline: watch::Sender<Instant>,
}

impl Authority {
    pub fn new(signal: watch::Sender<Control>, deadline: Instant) -> Self {
        Self {
            signal,
            refused: Arc::default(),
            readable: AtomicBool::new(false),
            deadline: watch::Sender::new(deadline),
        }
    }

    /// The attempt owns one clock, even if the model changes.
    pub fn constrain(&self, limit: impl FnOnce(Instant) -> Instant) -> bool {
        self.deadline.send_if_modified(|current| {
            let next = limit(*current);
            if next >= *current {
                return false;
            }
            *current = next;
            true
        })
    }

    /// A newly shortened deadline can already be in the past while the
    /// independent timer task is waiting to be scheduled.
    pub(super) fn expired(&self) -> bool {
        if Instant::now() < self.deadline() {
            return false;
        }
        interrupt(&self.signal);
        true
    }

    pub(super) fn deadline(&self) -> Instant {
        *self.deadline.borrow()
    }

    pub fn timer(&self) -> impl Future<Output = ()> + use<> {
        let mut deadline = self.deadline.subscribe();
        let control = self.signal.clone();
        async move {
            loop {
                let until = *deadline.borrow_and_update();
                tokio::select! {
                    _ = tokio::time::sleep_until(until) => break,
                    changed = deadline.changed() => if changed.is_err() { return },
                }
            }
            interrupt(&control);
        }
    }

    pub fn read_started(&self) {
        self.readable.store(true, Ordering::Release);
    }

    pub fn read_finished(&self) {
        let signal = self.signal.borrow();
        if *signal != Control::Lost {
            self.readable.store(false, Ordering::Release);
        }
    }

    pub async fn revoked(&self) {
        let mut state = self.signal.subscribe();
        let _ = state.wait_for(|signal| *signal == Control::Lost).await;
        if self.readable.load(Ordering::Acquire) {
            self.refused.notified().await;
        }
    }
}

fn interrupt(control: &watch::Sender<Control>) {
    control.send_if_modified(|state| {
        if *state != Control::Run {
            return false;
        }
        *state = Control::Interrupt;
        true
    });
}

use super::{Effect, Report, Store, Stream, Worker};
use anyhow::Result;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

impl Worker {
    /// Read only. Never start a prompt, issue a tool response or request a
    /// continuation after the lease has expired. A rejected event upload
    /// still cancels the entire attempt through the outer fence.
    pub(super) async fn buffered(
        &mut self,
        stream: &Stream,
        report: &mut Report,
        store: &Store,
        id: &str,
        mut effects: Vec<Effect>,
    ) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(10);
        report.handoff = None;
        report.account = None;
        loop {
            effects.retain(|effect| matches!(effect, Effect::Event(_)));
            self.apply(effects, stream, report, store, id).await?;
            if !self.adapter.active() {
                return Ok(());
            }
            // An always-ready pipe can repeatedly win against timeout_at.
            // Check the absolute deadline before polling the next frame.
            if Instant::now() >= until {
                break;
            }
            match timeout_at(until, self.receive(store, id)).await {
                Ok(Ok(Some(batch))) => effects = batch,
                Ok(Ok(None)) => {
                    effects = self.finish_exit().await?;
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => break,
            }
        }
        let _ = self.child.kill().await;
        report.outcome = "interrupted";
        report.text.clear();
        report.partial.clear();
        report.error = Value::Null;
        report.limit = false;
        report.busy = None;
        stream.append("diagnostic", json!({"end_reason":"Computer lost or heartbeat stopped (execution lease expired)"})).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn changing_providers_never_extends_an_attempt() {
        let start = Instant::now();
        let (tx, mut state) = watch::channel(Control::Run);
        let authority = Authority::new(tx, start + Duration::from_secs(100));
        let task = tokio::spawn(authority.timer());
        tokio::time::sleep(Duration::from_secs(1)).await;
        authority.constrain(|_| start + Duration::from_secs(40));
        authority.constrain(|_| start + Duration::from_secs(85));
        state.changed().await.unwrap();
        assert_eq!(*state.borrow(), Control::Interrupt);
        assert_eq!(start.elapsed(), Duration::from_secs(40));
        task.await.unwrap();
    }
    use crate::{
        state::Config,
        turn::{Engine, LeaseLost},
    };
    use tokio::net::TcpListener;

    #[tokio::test(start_paused = true)]
    async fn expiry_before_timer_poll_prevents_launch_without_overwriting_lease_loss() {
        let start = Instant::now();
        for initial in [Control::Run, Control::Lost] {
            let authority = Authority::new(
                watch::Sender::new(initial.clone()),
                start + Duration::from_secs(60),
            );
            let timer = authority.timer();
            assert!(!authority.expired());
            assert!(authority.constrain(|_| start));
            assert!(!authority.constrain(|_| start + Duration::from_secs(120)));
            assert!(authority.expired());
            let expected = if initial == Control::Lost {
                Control::Lost
            } else {
                Control::Interrupt
            };
            assert!(*authority.signal.borrow() == expected);
            timer.await;
            assert!(*authority.signal.borrow() == expected);
        }
    }

    #[tokio::test]
    async fn a_cancelled_placement_cannot_return_an_already_lost_claim() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let path = dir.path().join("runner.json");
        std::fs::write(
            &path,
            json!({"synthetic":true,"url":format!("http://{}",socket.local_addr()?)}).to_string(),
        )?;
        let engine = Engine::new(&Config::open(&path)?)?;
        let (sender, control) = watch::channel(Control::Run);
        sender.send_replace(Control::Lost);
        let finish = async {
            for held in [true, false] {
                let err = engine
                    .unstarted("cancelled", &control, held)
                    .await
                    .unwrap_err();
                assert!(err.is::<LeaseLost>());
            }
            assert!(!engine.store.pending("cancelled")?.exists());
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {
            result=finish=>result,
            _=socket.accept()=>panic!("sent a request after losing the lease"),
        }
    }
}
