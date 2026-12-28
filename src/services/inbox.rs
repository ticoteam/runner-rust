//! Synthetic inbox jobs. One supervisor owns the drain, its pending wake and
//! the lifetime of every child. No caller-supplied executable is accepted.
mod provider;
pub use provider::child;

use crate::{
    hub::{Hub, Refusal},
    state,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{task::JoinSet, time::Instant};

pub struct Inbox {
    root: PathBuf,
    hub: Hub,
    worker: JoinSet<()>,
    pending: bool,
    closing: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    retry: Option<Instant>,
}

impl Inbox {
    pub fn new(root: &Path, hub: Hub) -> Result<Self> {
        Ok(Self {
            root: state::temporary(root)?,
            hub,
            worker: JoinSet::new(),
            pending: false,
            closing: Arc::default(),
            paused: Arc::default(),
            retry: None,
        })
    }

    /// No real plans are held by this worker. The only interpreted field in
    /// the first (and only) answer is the boolean wake.
    pub async fn poll(&mut self) {
        if self.closing.load(Ordering::Acquire)
            || self.paused.load(Ordering::Acquire)
            || self.retry.is_some_and(|at| at > Instant::now())
        {
            return;
        }
        match self
            .hub
            .post("runner-claude-logins", &json!({"live":[]}), "")
            .await
        {
            Ok(answer) if answer["inbox_rewrites"] == true => {
                self.trigger();
            }
            Err(e)
                if e.downcast_ref::<Refusal>()
                    .is_some_and(|r| matches!(r.status, 404 | 405 | 422)) =>
            {
                self.retry = Some(Instant::now() + Duration::from_secs(600));
            }
            _ => {}
        }
    }

    pub fn busy(&self) -> bool {
        !self.worker.is_empty()
    }

    pub fn trigger(&mut self) -> bool {
        if self.closing.load(Ordering::Acquire) || self.paused.load(Ordering::Acquire) {
            return false;
        }
        if self.busy() {
            self.pending = true;
            return false;
        }
        let root = self.root.clone();
        let hub = self.hub.clone();
        let closing = self.closing.clone();
        let paused = self.paused.clone();
        self.worker.spawn(async move {
            drain(&root, &hub, &closing, &paused).await;
        });
        true
    }

    /// Joining is cancel-safe in the supervisor's select loop. A late wake
    /// arriving after task completion but before join also gets another pass.
    pub async fn finished(&mut self) {
        self.worker.join_next().await;
        if std::mem::take(&mut self.pending) {
            self.trigger();
        }
    }

    pub fn close(&mut self) {
        self.closing.store(true, Ordering::Release);
        self.pending = false;
    }

    /// An update can be withdrawn. Complete any in-flight claim, but
    /// require a new wake after the update releases the gate.
    pub fn pause(&mut self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if paused {
            self.pending = false;
        }
    }
}

async fn drain(root: &Path, hub: &Hub, closing: &AtomicBool, paused: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(80);
    for _ in 0..24 {
        if closing.load(Ordering::Acquire)
            || paused.load(Ordering::Acquire)
            || Instant::now() >= deadline
        {
            break;
        }
        let Ok(answer) = hub
            .post("runner-inbox-rewrites/claim", &json!({}), "")
            .await
        else {
            break;
        };
        let job = &answer["job"];
        let Some(id) = job["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            break;
        };
        // The budget applies between claims. Even a job that runs across
        // the boundary needs a completion, including a failed execution.
        let result = if closing.load(Ordering::Acquire) {
            None
        } else {
            provider::run(root, job).await
        };
        let body = json!({"id":id,"result":result});
        if hub
            .post("runner-inbox-rewrites/complete", &body, "")
            .await
            .is_err()
        {
            break;
        }
    }
}
