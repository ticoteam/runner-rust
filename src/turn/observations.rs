use super::{Report, Store, Value, flight};

impl Report {
    /// Record provider events before any presentation filtering. The first
    /// frame may precede the first visible words by a full model round trip.
    pub(super) fn observe(&mut self, store: &Store, id: &str, kind: &str, event: &Value) {
        match kind {
            "message" | "delta" => {
                if !self.output_seen {
                    self.output_seen = true;
                    flight::mark(store, id, "first_output");
                }
                if !self.text_seen
                    && (kind == "message" || event["delta_kind"] != "thought")
                    && event["text"].as_str().is_some_and(|s| !s.trim().is_empty())
                {
                    self.text_seen = true;
                    flight::mark(store, id, "first_text");
                }
            }
            "tokens" => {
                self.meter.record(event);
                // Keep the latest cumulative counts. Model calls are additive
                // across providers and remain unknown without a request list.
                self.tokens_in = event["input"].as_u64().or(self.tokens_in);
                self.tokens_out = event["output"].as_u64().or(self.tokens_out);
                if let Some(requests) = event["usage"]["requests"].as_array() {
                    flight::model_calls(store, id, requests.len());
                }
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{Duration, advance};

    #[tokio::test(start_paused = true)]
    async fn reply_clock_and_listed_requests_follow_provider_evidence() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store(root.path().to_owned());
        let _guard = flight::start(&store);
        flight::set_timings(&store, true);
        for reply in ["message", "delta"] {
            let mut report = Report::default();
            let timings = || flight::timings(&store, reply).unwrap();
            flight::mark(&store, reply, "claimed");
            report.observe(&store, reply, "tool", &json!({"text":"Synthetic tool"}));
            assert!(timings()["phases"].get("first_output").is_none());
            advance(Duration::from_millis(12)).await;
            report.observe(
                &store,
                reply,
                "delta",
                &json!({"delta_kind":"thought","text":"Synthetic thought"}),
            );
            report.observe(&store, reply, "message", &json!({"text":" \n\t"}));
            report.observe(&store, reply, "tokens", &json!({"input":12,"output":2}));
            assert!(timings().get("model_calls").is_none());
            assert!(timings()["phases"].get("first_text").is_none());
            advance(Duration::from_millis(25)).await;
            report.observe(&store, reply, reply, &json!({"text":"Visible reply"}));
            report.observe(
                &store,
                reply,
                "tokens",
                &json!({"usage":{"requests":[[4,0,1,1],[2,0,1,0]]}}),
            );
            assert_eq!(timings()["model_calls"], 2);
            advance(Duration::from_millis(8)).await;
            let mut fallback = Report::default();
            fallback.observe(&store, reply, "message", &json!({"text":"Fallback"}));
            fallback.observe(
                &store,
                reply,
                "tokens",
                &json!({"usage":{"requests":[[3,1,2,1]]}}),
            );
            assert_eq!(timings()["model_calls"], 3);
            assert_eq!(timings()["phases"]["first_output"], 12);
            assert_eq!(timings()["phases"]["first_text"], 37);
        }
        Ok(())
    }
}
