//! A hold belongs to the primary login, even when a different provider
//! can run the job. A timestamp is for display. Only the hub clears a hold.
use super::{Report, Stream, Value, json, segment};
use anyhow::Result;

pub(super) struct Hold {
    primary: String,
    time: String,
    next: Option<String>,
}

impl Hold {
    pub(super) fn read(config: &Value) -> Option<Self> {
        let stamp = config["primary_held"].as_str().filter(|s| !s.is_empty())?;
        let primary = config["runtime"]
            .as_str()
            .or_else(|| config["harness"].as_str())
            .and_then(|s| segment(s).ok())
            .unwrap_or("primary")
            .to_owned();
        let time = chrono::DateTime::parse_from_rfc3339(stamp)
            .ok()
            .map(|v| {
                v.with_timezone(&chrono::Utc)
                    .format(" until %H:%M UTC")
                    .to_string()
            })
            .unwrap_or_default();
        Some(Self {
            primary,
            time,
            next: None,
        })
    }

    pub(super) fn choose(&mut self, attempt: &Value, options: &mut Vec<Value>) {
        if options.is_empty() || !crate::continuity::may_fallback(attempt, true, false, false) {
            options.clear();
            return;
        }
        let row = &attempt["config"]["fallback"];
        let explicit = row["harness"].as_str().filter(|name| {
            segment(name).is_ok()
                && row["off"] != true
                && row["ready"] != false
                && row["model"].as_str().is_some_and(|s| !s.is_empty())
        });
        self.next = options
            .get(1)
            .and_then(|row| row["harness"].as_str())
            .or(explicit)
            .map(str::to_owned);
    }

    pub(super) async fn announce(&self, stream: &Stream) -> Result<()> {
        if let Some(name) = &self.next {
            let text = format!(
                "{} login held (usage limit){}; running this turn on {name}",
                self.primary, self.time
            );
            stream
                .append("diagnostic", json!({"text":text,"fallback":name}))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn unavailable(&self, stream: &Stream, report: &mut Report) -> Result<()> {
        self.announce(stream).await?;
        let reason = if let Some(name) = &self.next {
            stream.append("diagnostic",json!({"text":"RuntimeError: fallback harness interrupted; inspect local runner"})).await?;
            format!(
                "{} login held (usage limit); its fallback {name} did not start on this computer",
                self.primary
            )
        } else {
            format!(
                "{} login held (usage limit){}, and no fallback is ready on this computer",
                self.primary, self.time
            )
        };
        stream
            .append("error", json!({"error":reason,"limit":true}))
            .await?;
        report.error = json!(reason);
        report.limit = true;
        report.outcome = "failed";
        Ok(())
    }
}
