//! A session retains the latest plan. A turn only deduplicates what it saw.
use super::{Adapter, Value, event, json};

/// Store just the three plan fields we can report. An absent key leaves the
/// previous value alone, while a null key clears it, including across parking.
#[derive(Default)]
pub(crate) struct CodexPlan(serde_json::Map<String, Value>);

impl CodexPlan {
    pub(crate) fn observe(&mut self, limits: &Value) {
        let plan = match &limits["limitId"] {
            Value::Null | Value::Bool(false) => true,
            Value::String(name) => matches!(name.as_str(), "" | "codex"),
            _ => false,
        };
        if !plan {
            return;
        }
        if let Some(tier) = limits.get("planType") {
            self.0.insert("planType".into(), json!(tier.as_str()));
        }
        for key in ["primary", "secondary"] {
            if let Some(window) = limits.get(key) {
                self.0.insert(key.into(), reading(window));
            }
        }
    }

    fn events(&self) -> Vec<Value> {
        let tier = self.0.get("planType").unwrap_or(&Value::Null);
        let primary = match tier.as_str() {
            Some("free" | "go") => 30 * 24 * 60,
            _ => 5 * 60,
        };
        let mut rows = Vec::new();
        for (key, minutes) in [("primary", primary), ("secondary", 7 * 24 * 60)] {
            if let Some(mut row) = self.0.get(key).filter(|v| v.is_object()).cloned() {
                if row["window_minutes"].is_null() {
                    row["window_minutes"] = json!(minutes);
                }
                row["plan_type"] = tier.clone();
                rows.push(row);
            }
        }
        rows
    }
}

// Each position is replaced as a unit. A fresh percentage without a reset
// cannot inherit an older deadline. Missing percentages emit no blank row.
fn reading(window: &Value) -> Value {
    let used = &window["usedPercent"];
    let Some(percent) = used.as_f64().filter(|v| v.is_finite()) else {
        return Value::Null;
    };
    let percent = if (0.0..=100.0).contains(&percent) {
        used.clone()
    } else {
        json!(percent.clamp(0.0, 100.0))
    };
    let reset = window["resetsAt"]
        .as_f64()
        .filter(|v| v.is_finite() && *v > 0.0)
        .and_then(|v| chrono::DateTime::from_timestamp(v.floor() as i64, 0))
        .map(|t| t.to_rfc3339());
    json!({
        "used_percent": percent,
        "resets_at": reset,
        "window_minutes": window.get("windowDurationMins").filter(|v| v.is_number())
    })
}

impl Adapter {
    pub(crate) fn absorb_parked_limits(&mut self, updates: CodexPlan) {
        self.codex.limits.0.extend(updates.0);
    }

    pub(super) fn codex_limits(&mut self, params: &Value) {
        self.codex.limits.observe(&params["rateLimits"]);
        let rows = self.codex.limits.events();
        for row in &rows {
            if !self.codex.delivered.contains(row) {
                self.out.push(event(
                    "rate_limits",
                    params["threadId"].as_str(),
                    params["turnId"].as_str(),
                    row.clone(),
                ));
            }
        }
        self.codex.delivered = rows;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lifecycle::SessionOutput, providers::Effect};
    use std::time::Duration;
    use tokio::io::{AsyncWriteExt, BufReader, duplex, sink};

    #[tokio::test]
    async fn parked_pipe_merges_updates_without_marking_them_delivered() {
        let (mut writer, reader) = duplex(4096);
        let mut pipe = SessionOutput::with_input(BufReader::new(reader), "codex", sink());
        let mut adapter = Adapter::new("codex", json!({})).unwrap();
        let notify = |update: Value| json!({"method":"account/rateLimits/updated","params":{"rateLimits":update}});
        adapter.begin("synthetic");
        let first = notify(json!({"planType":"pro","primary":{"usedPercent":8},
            "secondary":{"usedPercent":20}}));
        assert_eq!(adapter.receive(first).len(), 2);
        pipe.park();
        let repeated = notify(json!({"primary":{"usedPercent":11}}));
        for frame in [
            repeated.clone(),
            notify(json!({"secondary":{"usedPercent":75}})),
            notify(json!({"secondary":{"usedPercent":82}})),
            notify(json!({"limitId":"model","secondary":{"usedPercent":100}})),
            // A following tool start makes the reader's progress observable.
            json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"x"}}}),
        ] {
            writer
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while !pipe.busy() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        pipe.resume_with_adapter(&mut adapter);
        let effects = adapter.receive(repeated.clone());
        let [Effect::Event(short), Effect::Event(long)] = effects.as_slice() else {
            panic!("expected both pending plan readings");
        };
        assert_eq!(short["used_percent"], 11);
        assert_eq!(long["used_percent"], 82);
        assert_eq!(long["plan_type"], "pro");
        assert!(adapter.receive(repeated).is_empty());
    }
}
