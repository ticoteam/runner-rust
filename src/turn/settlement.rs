//! Keep the lease until the hub accepts a result or permanently refuses it.
use super::{Engine, LeaseLost, Refusal, continuity, flight, shared, state};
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

impl Engine {
    /// False means historical only. Do not park a provider for a refused turn.
    pub(super) async fn complete(&self, id: &str, body: &Value) -> Result<bool> {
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
        let mut sent = self.hub.post(&endpoint, &body, &key).await;
        if sent
            .as_ref()
            .is_err_and(|e| e.downcast_ref::<Refusal>().is_some_and(Refusal::retry))
        {
            // The pinned run client retries once with up to 200 ms of jitter.
            let jitter = uuid::Uuid::new_v4().as_u128() % 200;
            tokio::time::sleep(Duration::from_millis(1000 + jitter as u64)).await;
            sent = self.hub.post(&endpoint, &body, &key).await;
        }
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
        continuity::settle(&self.store, id, true)?;
        shared::finish(&self.store, id)?;
        Ok(true)
    }
}
