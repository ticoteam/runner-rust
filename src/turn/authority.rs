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
}

impl Authority {
    pub fn new(signal: watch::Sender<Control>) -> Self {
        Self {
            signal,
            refused: Arc::default(),
            readable: AtomicBool::new(false),
        }
    }

    pub fn read_started(&self) {
        self.readable.store(true, Ordering::Release);
    }

    pub fn read_finished(&self) {
        if *self.signal.borrow() != Control::Lost {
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
    use crate::{
        state::Config,
        turn::{Engine, LeaseLost},
    };
    use tokio::net::TcpListener;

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
