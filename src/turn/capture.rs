//! Opt-in, memory-only trace of the built-in Codex and Claude fixtures.
//! No caller-supplied strings or raw lines go into the retained buffer.
use crate::hub::Hub;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::time::Instant;

const BUDGET: usize = 5_000_000;
const WITH_MARKERS: usize = BUDGET + 100_000;
const MASK: &str = "[redacted]";

#[derive(Clone)]
pub(super) struct Capture(Arc<Mutex<Option<Trace>>>);

struct Trace {
    start: Instant,
    first: Option<&'static str>,
    recording: bool,
    lines: String,
    omitted: u64,
}

impl Capture {
    pub(super) fn new(config: &Value) -> Option<Self> {
        if config.get("capture_stream")?.as_str()? != "on" {
            return None;
        }
        let trace = Trace {
            start: Instant::now(),
            first: None,
            recording: false,
            lines: String::new(),
            omitted: 0,
        };
        Some(Self(Arc::new(Mutex::new(Some(trace)))))
    }

    pub(super) fn attach(&self, runtime: &str) {
        let Ok(mut slot) = self.0.lock() else { return };
        let Some(trace) = slot.as_mut() else { return };
        let provider = match runtime {
            "codex" => "codex",
            "claude" | "claude-code" => "claude",
            _ => {
                trace.recording = false;
                return;
            }
        };
        trace.first.get_or_insert(provider);
        trace.recording = true;
        trace.push(json!({"dir":"start","provider":provider}));
    }

    pub(super) fn sent(&self, frame: &Value) {
        self.frame("out", || project(frame));
    }

    pub(super) fn received(&self, line: &str) {
        let line = line.trim();
        if !line.is_empty() {
            self.frame("in", || match serde_json::from_str::<Value>(line) {
                Ok(value) => project(&value),
                Err(_) => json!(MASK),
            });
        }
    }

    fn frame(&self, direction: &str, sanitized: impl FnOnce() -> Value) {
        if let Ok(mut slot) = self.0.lock()
            && let Some(trace) = slot.as_mut()
            && trace.recording
        {
            let mut row = json!({"dir":direction});
            row["frame"] = sanitized();
            trace.push(row);
        }
    }

    fn take(&self) -> Option<Value> {
        let trace = self.0.lock().ok()?.take()?;
        let provider = trace.first?;
        let mut body = json!({
            "provider":provider,
            "truncated":trace.omitted != 0,
            "dropped_bytes":trace.omitted
        });
        body["frames"] = Value::String(trace.lines);
        Some(body)
    }

    pub(super) async fn upload(self, hub: &Hub, id: &str) {
        if let Some(body) = self.take() {
            let path = format!("attempts/{id}/capture");
            let _ = hub.post(&path, &body, &format!("capture:{id}")).await;
        }
    }
}

impl Trace {
    fn push(&mut self, mut row: Value) {
        let ms = self.start.elapsed().as_millis() as u64;
        row["ms"] = json!(ms);
        let mut line = row.to_string();
        line.push('\n');
        let remaining = BUDGET.saturating_sub(self.lines.len());
        if line.len() > remaining {
            // A large row can fail while later, smaller rows still fit.
            let bytes = line.len();
            self.omitted = self.omitted.saturating_add(bytes as u64);
            line = json!({"dir":"skipped","bytes":bytes,"ms":ms}).to_string();
            line.push('\n');
        }
        if self.lines.len() + line.len() <= WITH_MARKERS {
            self.lines.push_str(&line);
        }
    }
}

// Retain only protocol structure, known fixture tags and fixed reply labels.
// Filter keys too. An echoed prompt may contain arbitrary escaped JSON.
fn project(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut kept = serde_json::Map::new();
            for (key, child) in map {
                let safe = match key.as_str() {
                    "method" | "type" | "subtype" | "role" | "status" => tag(child),
                    "params" | "thread" | "turn" | "item" | "input" => project(child),
                    "message" | "event" | "content" | "delta" | "text" => project(child),
                    "result" | "error" => project(child),
                    "id" | "turnId" | "threadId" | "session_id" | "itemId" => json!(MASK),
                    _ => continue,
                };
                kept.insert(key.clone(), safe);
            }
            Value::Object(kept)
        }
        Value::Array(items) => Value::Array(items.iter().map(project).collect()),
        Value::String(s) if matches!(s.as_str(), "Synthetic " | "reply" | "Synthetic reply") => {
            value.clone()
        }
        _ => json!(MASK),
    }
}

fn tag(value: &Value) -> Value {
    match value.as_str().unwrap_or_default() {
        "initialize" | "initialized" | "thread/start" | "thread/resume" => value.clone(),
        "thread/fork" | "thread/started" | "turn/start" | "turn/started" => value.clone(),
        "thread/goal/set" | "thread/goal/clear" | "thread/goal/updated" | "thread/goal/cleared" => {
            value.clone()
        }
        "turn/steer" | "turn/interrupt" | "turn/completed" => value.clone(),
        "thread/backgroundTerminals/list" | "thread/compact/start" | "thread/compacted" => {
            value.clone()
        }
        "item/started" | "item/completed" | "item/agentMessage/delta" => value.clone(),
        "agentMessage" | "userMessage" | "user" | "assistant" => value.clone(),
        "system" | "init" | "text" | "result" | "stream_event" => value.clone(),
        "content_block_delta" | "text_delta" | "control_request" => value.clone(),
        "control_response" | "success" | "failed" | "completed" | "interrupted" => value.clone(),
        _ => json!(MASK),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture() -> Capture {
        Capture::new(&json!({"capture_stream":"on"})).unwrap()
    }

    fn rows(body: &Value) -> Vec<Value> {
        body["frames"]
            .as_str()
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn exact_opt_in_and_supported_hosts_only() {
        assert!(Capture::new(&json!({})).is_none());
        for flag in [json!(true), json!("ON"), json!("off"), Value::Null] {
            assert!(Capture::new(&json!({"capture_stream":flag})).is_none());
        }
        let c = capture();
        for runtime in ["pi", "antigravity", "agy", "unknown"] {
            c.attach(runtime);
            c.received("{}");
        }
        assert!(c.take().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn fallback_shares_one_sanitized_timeline() {
        let c = capture();
        c.attach("claude-code");
        c.sent(&json!({"type":"user","message":{"content":[{"text":"fixture-canary"}]}}));
        c.received(r#" {"type":"assistant","text":"fixture\u002dcanary","fixture-canary":1} "#);
        c.received(" \r\n");
        c.received("fixture-canary");
        c.attach("pi");
        c.received("{}");
        tokio::time::advance(std::time::Duration::from_millis(17)).await;
        let next = c.clone();
        next.attach("codex");
        next.received(r#"{"method":"turn/completed","params":{"threadId":"fixture-canary"}}"#);
        let body = c.take().unwrap();
        next.sent(&json!({}));
        assert!(next.take().is_none());
        assert_eq!(body["provider"], "claude");
        assert!(!body["frames"].as_str().unwrap().contains("canary"));
        let records = rows(&body);
        assert_eq!(records.len(), 6);
        assert_eq!(
            records[0],
            json!({"dir":"start","provider":"claude","ms":0})
        );
        assert_eq!(records[1]["dir"], "out");
        assert_eq!(records[1]["frame"]["type"], "user");
        assert_eq!(records[1]["frame"]["message"]["content"][0]["text"], MASK);
        assert_eq!(records[2]["frame"]["text"], MASK);
        assert_eq!(records[3]["frame"], MASK);
        assert_eq!(records[4]["provider"], "codex");
        assert_eq!(records[5]["ms"], 17);
        assert_eq!(records[5]["dir"], "in");
        assert_eq!(records[5]["frame"]["method"], "turn/completed");
    }

    #[test]
    fn oversized_row_allows_the_ending_and_marker_reserve_is_bounded() {
        let c = capture();
        c.attach("codex");
        c.frame("in", || Value::String("x".repeat(BUDGET)));
        c.received(r#"{"method":"turn/completed"}"#);
        let body = c.take().unwrap();
        let records = rows(&body);
        assert_eq!(records[1]["dir"], "skipped");
        assert_eq!(records[1]["bytes"], body["dropped_bytes"]);
        assert!(body["dropped_bytes"].as_u64().unwrap() > BUDGET as u64);
        assert_eq!(body["truncated"], true);
        assert_eq!(records[2]["frame"]["method"], "turn/completed");

        let full = capture();
        full.attach("codex");
        {
            let mut slot = full.0.lock().unwrap();
            let trace = slot.as_mut().unwrap();
            trace.lines = " ".repeat(WITH_MARKERS - 1);
        }
        full.received("{}");
        let exhausted = full.take().unwrap();
        assert_eq!(
            exhausted["frames"].as_str().unwrap().len(),
            WITH_MARKERS - 1
        );
        assert!(exhausted["dropped_bytes"].as_u64().unwrap() > 0);
    }
}
