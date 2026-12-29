//! Announce a live session only when the hub has negotiated the route.
//! A source reservation fences the primary before a fallback receives input.
use crate::{
    continuity::Plan,
    hub::{Hub, Refusal},
    providers::Adapter,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[derive(Default, Clone, Copy)]
pub(super) struct Features {
    pub thread: bool,
    pub source: bool,
    pub capacity: bool,
    pub run_failure: bool,
    pub run_pushes: bool,
    pub limit_resets_at: bool,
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
        original: Option<&str>,
    ) -> Result<Option<Self>> {
        if !flags.thread || (side && !flags.source) || (!side && plan.keeps_thread()) {
            return Ok(None);
        }
        let endpoint = format!("attempts/{id}/thread");
        let Some(prepared) = adapter.thread_id() else {
            // A failed ACP handshake can carry a specific failure before
            // any session identity is assigned.
            if adapter.acp_selection_failed() {
                return Ok(None);
            }
            anyhow::bail!("missing prepared provider session");
        };
        let prepared = plan.thread(Some(prepared)).unwrap_or(prepared);
        let (key, source) = if side {
            // The hub must retire the primary identity even for a hop
            // which cannot be resumed by a later job.
            let descriptor = plan
                .live_source(Some(prepared))
                .context("invalid fallback thread")?;
            let harness = descriptor["harness"].as_str().unwrap_or_default();
            hub.post(
                &endpoint,
                &json!({"thread_id":prepared,"source_pending":true}),
                &format!("source-pending:{id}:{harness}"),
            )
            .await?;
            let runtime = descriptor["runtime"].as_str().unwrap_or_default();
            let key = format!("source-thread:{id}:{runtime}");
            // A resumed session or a completed ACP open already has a
            // provider identity. Both receipts must precede its prompt.
            if adapter.confirmed() || matches!(runtime, "antigravity" | "agy") {
                let body = json!({"thread_id":prepared,"source_continuation":descriptor});
                hub.post(&endpoint, &body, &key).await?;
                return Ok(None);
            }
            (key, Some(descriptor))
        } else {
            (format!("thread:{id}"), None)
        };
        let mut update = Self {
            hub: hub.clone(),
            endpoint,
            key,
            told: original.unwrap_or(prepared).to_owned(),
            source,
            retry: None,
            sent: false,
        };
        if adapter.confirmed() {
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
