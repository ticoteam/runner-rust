//! A hold belongs to the primary login, even when a different provider
//! can run the job. A timestamp is for display. Only the hub clears a hold.
use super::{Report, Stream, Value, json, segment};
use anyhow::Result;

mod sessions;
pub(super) use sessions::{confirm, describe, may_move, save};

/// Report each transition with its origin, cause and destination.
pub(super) async fn transition(
    stream: &Stream,
    from: &Value,
    to: &Value,
    limited: bool,
    company: bool,
) -> Result<()> {
    let name = |row: &Value| {
        row["runtime"]
            .as_str()
            .and_then(|name| segment(name).ok())
            .unwrap_or("provider")
            .to_owned()
    };
    let source = name(from);
    let target = name(to);
    let cause = if limited {
        "hit its usage limit"
    } else {
        "unavailable"
    };
    let suffix = if company {
        " (no fallback set; another provider signed in here)"
    } else {
        ""
    };
    let text = format!("{source} {cause}; running this turn on {target}{suffix}");
    stream
        .append("diagnostic", json!({"text":text,"fallback":target}))
        .await?;
    Ok(())
}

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
                && row["rejected"] != true
                && *name != self.primary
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

    pub(super) async fn unavailable(
        &self,
        stream: &Stream,
        report: &mut Report,
        refusal: Option<&str>,
    ) -> Result<()> {
        if refusal.is_none() {
            self.announce(stream).await?;
        }
        let reason = if let (Some(name), Some(why)) = (&self.next, refusal) {
            format!(
                "{} login held (usage limit); its fallback {name} did not start: {why}",
                self.primary
            )
        } else if let Some(name) = &self.next {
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
