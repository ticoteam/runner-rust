//! Announce a live session only when the hub has negotiated the route.
//! A source reservation fences the primary before a fallback receives input.
use crate::{
    continuity::Plan,
    hub::{Hub, Refusal},
    providers::Adapter,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Default, Clone, Copy)]
pub(super) struct Features {
    pub thread: bool,
    pub source: bool,
    pub capacity: bool,
}

pub(super) struct Handoff {
    hub: Hub,
    endpoint: String,
    key: String,
    told: String,
    source: Option<Value>,
    retry: Option<Value>,
    sent: bool,
}

impl Handoff {
    pub(super) async fn begin(
        hub: &Hub,
        flags: Features,
        id: &str,
        adapter: &Adapter,
        plan: &Plan,
        side: bool,
    ) -> Result<Option<Self>> {
        if !flags.thread || (side && !flags.source) {
            return Ok(None);
        }
        let endpoint = format!("attempts/{id}/thread");
        let told = adapter.thread_id().expect("prepared session").to_owned();
        let source = side.then(|| plan.source(Some(&told))).flatten();
        let key = if let Some(descriptor) = &source {
            let harness = descriptor["harness"].as_str().unwrap_or_default();
            hub.post(
                &endpoint,
                &json!({"thread_id":told,"source_pending":true}),
                &format!("source-pending:{id}:{harness}"),
            )
            .await?;
            let runtime = descriptor["runtime"].as_str().unwrap_or_default();
            format!("source-thread:{id}:{runtime}")
        } else if side {
            // A disposable side turn has no source binding to promise.
            return Ok(None);
        } else {
            format!("thread:{id}")
        };
        let mut update = Self {
            hub: hub.clone(),
            endpoint,
            key,
            told,
            source,
            retry: None,
            sent: false,
        };
        if side && adapter.confirmed() {
            update.confirm(adapter).await?;
        }
        Ok(Some(update))
    }

    pub(super) async fn confirm(&mut self, adapter: &Adapter) -> Result<()> {
        if self.sent || !adapter.confirmed() {
            return Ok(());
        }
        let Some(thread) = adapter.thread_id() else {
            return Ok(());
        };
        if self.source.is_none() && self.told == thread {
            return Ok(());
        }
        ensure!(
            crate::continuity::valid_thread(thread),
            "invalid confirmed provider thread"
        );
        let mut body = json!({"thread_id":thread});
        if let Some(source) = &mut self.source {
            source["thread_id"] = json!(thread);
            body["source_continuation"] = source.clone();
        }
        self.sent = true;
        if let Err(error) = self.hub.post(&self.endpoint, &body, &self.key).await {
            if error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) {
                return Err(error);
            }
            if self.source.is_some() && error.downcast_ref::<Refusal>().is_some_and(Refusal::retry)
            {
                self.retry = Some(body);
            }
        }
        Ok(())
    }

    pub(super) async fn finish(mut self, adapter: &Adapter) -> Result<()> {
        self.confirm(adapter).await?;
        // A failed confirmation must not replace a completed provider result.
        // Retry the original request once, without relaunching a provider.
        if let Some(body) = self.retry
            && let Err(error) = self.hub.post(&self.endpoint, &body, &self.key).await
            && error.downcast_ref::<Refusal>().is_some_and(Refusal::lost)
        {
            return Err(error);
        }
        Ok(())
    }
}
