//! Synthetic turn usage. A provider's context sample and its usage increment
//! can differ, especially after a resume or a repeated progress notification.

use serde::Deserialize;
use serde_json::{Value, json};

const TOKEN_LIMIT: u64 = 1_000_000_000_000;
const REQUEST_LIMIT: usize = 2_000;

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Features {
    pub usage_requests: bool,
    pub usage_request_main: bool,
    pub usage_cache_writes: bool,
    pub usage_cache_write_1h: bool,
}

/// Classify a synthetic readiness message using the built-in harness markers.
pub fn billing_for(runtime: &str, detail: &str) -> &'static str {
    let status = detail.to_lowercase();
    let signed_in = status.starts_with("signed in");
    let key = ["apikey", "api key", "api_key", "api-key"]
        .iter()
        .any(|marker| status.contains(marker));
    let plan = match runtime {
        "claude" | "claude-code" => true,
        "codex" => status.contains("chatgpt"),
        _ => false,
    };
    if signed_in && plan && !key {
        "subscription"
    } else {
        "api"
    }
}

fn billing(settings: &Value, runtime: &str) -> &'static str {
    let detail = settings["synthetic_sign_in"].as_str();
    match settings["source"].as_str() {
        Some("subscription") => "subscription",
        Some("bot" | "shared" | "computer" | "terminal") => "api",
        Some("login") if detail.is_none() => match runtime {
            "codex" | "claude" | "claude-code" => "subscription",
            _ => "api",
        },
        _ => billing_for(runtime, detail.unwrap_or_default()),
    }
}

fn bounded(name: &str, limit: usize) -> String {
    name.chars().take(limit).collect()
}

fn tokens(value: &Value) -> u64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or_default() as u64,
        Value::String(s) => s.parse().unwrap_or_default(),
        _ => 0,
    }
    .min(TOKEN_LIMIT)
}

#[derive(Default)]
enum Hourly {
    #[default]
    Unreported,
    Known(u64),
    Incomplete,
}

impl Hourly {
    fn include(&mut self, writes: u64, hour: &Value) {
        if hour.is_null() {
            if writes > 0 {
                *self = Self::Incomplete;
            }
        } else {
            match self {
                Self::Unreported => *self = Self::Known(tokens(hour)),
                Self::Known(sum) => *sum = sum.saturating_add(tokens(hour)),
                Self::Incomplete => {}
            }
        }
    }
}

struct Request {
    counts: [u64; 3],
    main: Option<bool>,
}

impl Request {
    fn read(row: &Value) -> Self {
        Self {
            counts: std::array::from_fn(|i| tokens(&row[i]).min(1_000_000_000)),
            main: row.get(3).map(|value| tokens(value) > 0),
        }
    }

    fn wire(self, features: Features) -> Value {
        let [plain, cached, output] = self.counts;
        match self.main.filter(|_| features.usage_request_main) {
            Some(main) => json!([plain, cached, output, u8::from(main)]),
            None => json!(self.counts),
        }
    }
}

#[derive(Default)]
struct Segment {
    labels: Value,
    infer_model: bool,
    input: u64,
    reads: u64,
    writes: u64,
    hourly: Hourly,
    output: u64,
    requests: Option<Vec<Request>>,
}

impl Segment {
    fn new(settings: &Value) -> Self {
        let runtime = settings["runtime"].as_str().unwrap_or_default();
        let harness = settings["harness"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or(runtime);
        let model = settings["model"].as_str().unwrap_or_default();
        let effort = settings["reasoning_effort"].as_str().unwrap_or_default();
        let profile = settings["profile"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(|name| bounded(name, 80));
        Self {
            labels: json!({
                "runtime": bounded(runtime, 60),
                "harness": bounded(harness, 60),
                "effort": bounded(effort, 60),
                "profile_used": profile,
                "model": bounded(model, 120),
                "billing": billing(settings, runtime),
            }),
            infer_model: matches!(model.trim(), "" | "default"),
            ..Self::default()
        }
    }

    fn spent(&self) -> bool {
        self.input > 0 || self.output > 0
    }

    fn observe(&mut self, event: &Value) {
        let usage = &event["usage"];
        if !usage.is_object() {
            return;
        }
        if self.infer_model
            && let Some(model) = event["model"].as_str().filter(|s| !s.is_empty())
        {
            self.labels["model"] = json!(bounded(model, 120));
        }
        let writes = tokens(&usage["cache_write"]);
        self.hourly.include(writes, &usage["cache_write_1h"]);
        self.input = self.input.saturating_add(tokens(&usage["input"]));
        self.reads = self.reads.saturating_add(tokens(&usage["cached"]));
        self.writes = self.writes.saturating_add(writes);
        self.output = self.output.saturating_add(tokens(&usage["output"]));
        if let Some(rows) = usage["requests"].as_array() {
            let saved = self.requests.get_or_insert_with(Vec::new);
            let remaining = REQUEST_LIMIT - saved.len();
            saved.extend(rows.iter().take(remaining).map(Request::read));
        }
    }

    // Normalize after summing. A stray cache observation can overlap input
    // in an earlier increment from the same provider.
    fn serve(&mut self, features: Features) -> [u64; 3] {
        let reads = self.reads.min(self.input);
        let mut plain = self.input - reads;
        if features.usage_cache_writes {
            let writes = self.writes.min(plain);
            plain -= writes;
            self.labels["cache_write_tokens"] = json!(writes.min(TOKEN_LIMIT));
            if features.usage_cache_write_1h
                && let Hourly::Known(hour) = self.hourly
            {
                self.labels["cache_write_1h_tokens"] = json!(hour.min(writes).min(TOKEN_LIMIT));
            }
        }
        [plain, reads, self.output].map(|n| n.min(TOKEN_LIMIT))
    }
}

/// One meter follows a turn through its provider changes. Only providers
/// which incurred usage occupy one of the two slots in the completion.
#[derive(Default)]
pub struct Meter {
    spent: Vec<Segment>,
    active: Option<Segment>,
}

impl Meter {
    pub fn full(&self) -> bool {
        self.spent.len() + usize::from(self.active.as_ref().is_some_and(Segment::spent)) >= 2
    }

    fn close(&mut self) {
        if let Some(segment) = self.active.take().filter(Segment::spent) {
            self.spent.push(segment);
        }
    }

    /// Call once per selected provider. Follow-ups stay in the same segment.
    pub fn begin(&mut self, settings: &Value) {
        self.close();
        if !self.full() {
            self.active = Some(Segment::new(settings));
        }
    }

    /// Accept the payload of a normalized tokens event.
    pub fn record(&mut self, event: &Value) {
        if let Some(segment) = &mut self.active {
            segment.observe(event);
        }
    }

    pub fn finish(mut self, features: Features) -> Option<Value> {
        self.close();
        let mut total = [0u64; 3];
        let mut parts = Vec::with_capacity(self.spent.len());
        let mut summary = None;
        let fields = ["input_tokens", "cached_tokens", "output_tokens"];
        for mut segment in self.spent {
            let counts = segment.serve(features);
            let mut part = segment.labels;
            for (i, field) in fields.iter().enumerate() {
                part[*field] = json!(counts[i]);
                total[i] = (total[i] + counts[i]).min(TOKEN_LIMIT);
            }
            // Only these three counts roll up. All other summary fields,
            // including the cache write split, describe the last used hop.
            summary = Some(part.clone());
            if features.usage_requests
                && let Some(rows) = segment.requests
            {
                let rows = rows.into_iter().map(|r| r.wire(features));
                part["requests"] = Value::Array(rows.collect());
            }
            parts.push(part);
        }
        let mut report = summary?;
        for (field, sum) in fields.into_iter().zip(total) {
            report[field] = json!(sum);
        }
        report["segments"] = Value::Array(parts);
        Some(report)
    }
}
