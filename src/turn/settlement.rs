//! Keep the lease until the hub accepts a result or permanently refuses it.
use super::{Engine, LeaseLost, Refusal, continuity, flight, shared, state};
use crate::delivery::compat;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::time::Duration;

/// Only a retryable failure of the completion POST may free a lane
/// while leaving a saved reply for another maintenance pass.
#[derive(Debug)]
pub(crate) struct PendingCompletion;

impl std::fmt::Display for PendingCompletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("completion pending hub receipt")
    }
}

pub(crate) enum SavedResult {
    Native(String),
    Imported(compat::Completion),
}

impl Engine {
    async fn post_result(&self, endpoint: &str, body: &Value, key: &str) -> Result<()> {
        let mut sent = self.hub.post(endpoint, body, key).await;
        if sent
            .as_ref()
            .is_err_and(|e| e.downcast_ref::<Refusal>().is_some_and(Refusal::retry))
        {
            // The pinned run client retries once with up to 200 ms of jitter.
            let jitter = uuid::Uuid::new_v4().as_u128() % 200;
            tokio::time::sleep(Duration::from_millis(1000 + jitter as u64)).await;
            sent = self.hub.post(endpoint, body, key).await;
        }
        sent.map(drop)
    }

    pub(super) async fn acknowledge_input(&self, id: &str, mid: &str) -> Result<()> {
        let endpoint = format!("attempts/{id}/inputs/{mid}/ack");
        match self
            .post_result(&endpoint, &json!({}), &format!("input-ack:{id}:{mid}"))
            .await
        {
            Err(error)
                if error
                    .downcast_ref::<Refusal>()
                    .is_some_and(|r| r.status == 404) =>
            {
                Ok(())
            }
            result => result,
        }
    }

    // Imported completions have a native journal but no native pending file.
    // The source database remains read-only and its body is already canonical.
    pub(super) async fn retry_import(&self, saved: &compat::Completion) -> Result<()> {
        let id = &saved.attempt;
        let root = &self.store.0;
        let stream = match self.delivery.start(root, id, self.publisher()) {
            Err(error) if error.is::<LeaseLost>() => return Ok(()),
            other => other?,
        };
        stream.finish().await?;
        let endpoint = format!("attempts/{id}/complete");
        match self.post_result(&endpoint, &saved.body, &saved.key).await {
            Ok(()) => compat::complete(root, id),
            Err(error) => match error.downcast_ref::<Refusal>() {
                Some(reason) if reason.lost() => self.delivery.retire(root, id),
                Some(reason) if reason.retry() => Err(error.context(PendingCompletion)),
                Some(reason) => {
                    let marker = root.join("delivery").join(format!("{id}.refused"));
                    state::write(&marker, &json!({"status":reason.status}))
                }
                None => Err(error),
            },
        }
    }

    /// False means historical only. Do not park a provider for a refused turn.
    pub(super) async fn complete(&self, id: &str, body: &Value) -> Result<bool> {
        self.deliver_result(id, body, continuity::Receipt::Live)
            .await
    }

    pub(super) async fn deliver_result(
        &self,
        id: &str,
        body: &Value,
        receipt: continuity::Receipt,
    ) -> Result<bool> {
        // The provisional journal record uses a local crash marker.
        let mut body = std::borrow::Cow::Borrowed(body);
        if body.get("error").is_some() {
            let saved = body
                .to_mut()
                .as_object_mut()
                .context("invalid completion")?;
            if let Some(reason) = saved.remove("error")
                && reason.is_string()
                && saved.get("text").is_none_or(|s| s == "")
            {
                saved.insert("text".into(), reason);
            }
        }
        let endpoint = format!("attempts/{id}/complete");
        let key = format!("complete:{id}");
        let sent = self.post_result(&endpoint, &body, &key).await;
        // Receipt ends the lease. The local session and SQLite settlement
        // below may wait for storage, while renewal has a separate executor.
        if let Some(renewal) = &self.renewal {
            renewal.abort();
        }
        if let Err(error) = sent {
            let Some(reason) = error.downcast_ref::<Refusal>() else {
                return Err(error);
            };
            if reason.lost() {
                return Err(LeaseLost.into());
            }
            if reason.retry() {
                return Err(error.context(PendingCompletion));
            }
            // Persist the fence before local settlement. Crash recovery may
            // still find a pending file but must never resend rejected output.
            let marker = self.store.0.join("delivery").join(format!("{id}.refused"));
            std::fs::create_dir_all(marker.parent().expect("delivery directory"))?;
            state::write(&marker, &json!({"status":reason.status}))?;
            continuity::settle(&self.store, id, false)?;
            shared::finish(&self.store, id)?;
            self.store
                .flight("result.refused", json!({"status":reason.status}))?;
            if body["outcome"] == "completed"
                && matches!(reason.code.as_str(), "privacy" | "escape")
            {
                // Never repeat diagnostic details or provider text in the
                // fallback notice. The original remains in local history.
                let notice = json!({"outcome":"failed","text":"The hub refused this turn's reply",
                                    "last_seq":body["last_seq"]});
                let _ = self
                    .hub
                    .post(&endpoint, &notice, &format!("{key}:refused"))
                    .await;
            }
            return Ok(false);
        }
        flight::mark(&self.store, id, "complete_posted");
        continuity::finish(&self.store, id, Some(receipt))?;
        shared::finish(&self.store, id)?;
        Ok(true)
    }
}
