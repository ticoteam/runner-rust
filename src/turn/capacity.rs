//! A retry after capacity exhaustion always belongs to the current thread.
//! Another provider must never repeat actions already taken here.
use super::{Control, Effect, Report, Stream, Worker};
use anyhow::Result;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::watch, time::sleep};

const RETRIES: u32 = 5;

fn delay(base: Duration, index: u32) -> Duration {
    base * (1_u32 << index).min(15)
}

impl Worker {
    pub(super) async fn capacity_retry(
        &mut self,
        count: &mut u32,
        base: Duration,
        report: &mut Report,
        stream: &Stream,
        control: &mut watch::Receiver<Control>,
    ) -> Result<Option<Vec<Effect>>> {
        if self.adapter.capacity_start_pending() {
            report.busy = None;
            report.limit = false;
            report.outcome = "failed";
            report.error = json!(
                "Model retry could not be confirmed. Review the thread before repeating work."
            );
            stream
                .append("error", json!({"error":report.error}))
                .await?;
            return Ok(None);
        }
        let Some(failure) = &report.busy else {
            return Ok(None);
        };
        if *count >= RETRIES || !self.adapter.can_retry_capacity(failure) {
            return Ok(None);
        }
        let wait = delay(base, *count);
        *count += 1;
        let note = format!("Model overloaded, retrying ({}/{RETRIES})", *count);
        stream.append("error", json!({"error":note})).await?;
        tokio::select! {
            biased;
            _ = control.wait_for(|signal| *signal != Control::Run) => {
                report.limit = false;
                report.busy = None;
                report.error = Value::Null;
                return Ok(None);
            }
            _ = sleep(wait) => {}
        }
        // Child::wait closes its stdin and would kill a healthy RPC session.
        if self.child.try_wait()?.is_some() {
            return Ok(None);
        }
        let batch = self.adapter.retry_capacity(failure);
        if batch.is_empty() {
            return Ok(None);
        }
        report.busy = None;
        report.limit = false;
        report.text.clear();
        report.partial.clear();
        report.error = Value::Null;
        report.outcome = "";
        Ok(Some(batch))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normal_waits_double_and_cap_at_thirty_seconds() {
        assert_eq!(
            (0..RETRIES)
                .map(|index| delay(Duration::from_secs(2), index).as_secs())
                .collect::<Vec<_>>(),
            [2, 4, 8, 16, 30]
        );
    }
}
