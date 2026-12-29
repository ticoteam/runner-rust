//! One owner moves between sync rounds. Slow loopback imports must not block
//! claim processing, and an importer hint received in flight must survive.
use crate::{hub::Hub, jobs::SideJobs};
use anyhow::{Context, Result};
use serde_json::Value;
use tokio::{sync::watch, task::JoinSet};

pub(super) struct Imports {
    idle: Option<SideJobs>,
    tasks: JoinSet<(SideJobs, Result<()>)>,
    hinted: bool,
}

impl Imports {
    pub(super) fn new(side: SideJobs) -> Self {
        Self {
            idle: Some(side),
            tasks: JoinSet::new(),
            hinted: false,
        }
    }

    pub(super) fn hint(&mut self) {
        self.hinted = true;
    }
    pub(super) fn busy(&self) -> bool {
        !self.tasks.is_empty()
    }

    pub(super) fn schedule(
        &mut self,
        hub: &Hub,
        config: Value,
        now: u64,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let Some(mut owner) = self.idle.take() else {
            return;
        };
        if std::mem::take(&mut self.hinted) {
            owner.hint();
        }
        let hub = hub.clone();
        self.tasks.spawn(async move {
            let outcome = tokio::select! {
                biased;
                _=shutdown.wait_for(|closed|*closed)=>Ok(()),
                result=sync(&mut owner,&hub,config,now)=>result,
            };
            (owner, outcome)
        });
    }

    pub(super) async fn finished(&mut self) -> Result<bool> {
        let (owner, result) = self
            .tasks
            .join_next()
            .await
            .context("missing importer task")??;
        self.idle = Some(owner);
        result?;
        Ok(self.hinted)
    }

    pub(super) async fn stop(&mut self) {
        if self.busy() {
            let _ = self.finished().await;
        }
        if let Some(owner) = &mut self.idle {
            owner.shutdown().await;
        }
    }
}

async fn sync(owner: &mut SideJobs, hub: &Hub, config: Value, now: u64) -> Result<()> {
    let events = owner.tick_hub(now, &config, hub).await?;
    for row in events["reports"].as_array().into_iter().flatten() {
        let path = row["path"].as_str().context("invalid service report")?;
        let _ = hub.post(path, &row["body"], "").await;
    }
    Ok(())
}
