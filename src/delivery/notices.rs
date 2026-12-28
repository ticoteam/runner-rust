//! Incremental decoder for the synthetic hub's server-sent events.
//! Keep a decoder across reconnects and call disconnect on a broken body.

use anyhow::{Result, ensure};
use serde_json::Value;
use std::time::Duration;

pub const CATCH_UP: &[&str] = &[
    "claim",
    "sync",
    "config",
    "heartbeat",
    "logins",
    "harness",
    "imports",
    "refresh",
    "claude_logins",
    "importers",
];

pub fn channels(kind: &str) -> &'static [&'static str] {
    match kind {
        "work" => &["claim"],
        "assignments" | "repositories" => &["sync"],
        "credentials" => &["sync", "keys"],
        "config" => &["sync", "config"],
        "worktrees" | "restart" | "performance" | "browser_exit" | "capacity" | "kept_sessions" => {
            &["heartbeat"]
        }
        "logins" => &["logins"],
        "harness_actions" => &["harness"],
        "credential_imports" => &["imports"],
        "subscription_refresh" => &["refresh", "claude_logins"],
        "importers" => &["importers"],
        "screen_open" | "pushed" | "voice_inputs" => &[],
        _ => CATCH_UP,
    }
}

#[derive(Debug)]
pub struct Notice {
    pub kind: String,
    pub channels: Vec<&'static str>,
    pub data: Value,
    pub id: Option<String>,
}

impl Notice {
    pub fn wakes_turn(&self, bot: &str) -> bool {
        self.channels == CATCH_UP
            || (self.kind == "work"
                && self.data["bots"]
                    .as_array()
                    .is_none_or(|bots| bots.is_empty() || bots.iter().any(|value| value == bot)))
    }

    pub fn wakes_voice(&self, attempt: &str, call: &str) -> bool {
        matches!(self.kind.as_str(), "ready" | "reset")
            || (self.kind == "voice_inputs"
                && self.data["attempt_id"]
                    .as_str()
                    .or_else(|| self.data["run_id"].as_str())
                    == Some(attempt)
                && self.data["call_id"] == call)
    }
}

#[derive(Default)]
struct Frame {
    event: String,
    id: Option<String>,
    body: String,
}

#[derive(Default)]
pub struct Notices {
    current: Frame,
    line: Vec<u8>,
    cr: bool,
    cursor: Option<String>,
    release: Option<Value>,
    live: bool,
    comment: bool,
}

impl Notices {
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn live(&self) -> bool {
        self.live
    }

    pub(crate) fn take_keepalive(&mut self) -> bool {
        std::mem::take(&mut self.comment)
    }

    pub fn disconnect(&mut self) {
        self.comment = false;
        self.current = Frame::default();
        self.line.clear();
        self.cr = false;
        self.live = false;
    }

    /// Process arbitrary chunks, including split CRLF and split UTF-8 sequences.
    /// A cursor only advances after a complete, valid event.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Notice>> {
        // The consumer receives either every frame in a chunk or none of them.
        let prior = (self.cursor.clone(), self.release.clone());
        self.decode(chunk).inspect_err(|_| {
            self.disconnect();
            (self.cursor, self.release) = prior;
        })
    }

    fn decode(&mut self, chunk: &[u8]) -> Result<Vec<Notice>> {
        let mut notices = Vec::new();
        for &byte in chunk {
            let prior_cr = self.cr;
            self.cr = byte == b'\r';
            if prior_cr && byte == b'\n' {
                continue;
            }
            if !matches!(byte, b'\n' | b'\r') {
                self.line.push(byte);
                ensure!(
                    self.line.len() + self.current.body.len() <= 1_000_000,
                    "oversize notice"
                );
                continue;
            }
            if self.line.is_empty() {
                let frame = std::mem::take(&mut self.current);
                if !frame.body.is_empty() {
                    let data = serde_json::from_str(&frame.body)?;
                    notices.push(self.dispatch(frame.event, frame.id, data));
                }
                continue;
            }
            let line = std::str::from_utf8(&self.line)?;
            self.comment |= line.starts_with(':');
            let (field, raw) = line.split_once(':').unwrap_or((line, ""));
            let text = raw.strip_prefix(' ').unwrap_or(raw);
            match field {
                "event" => self.current.event = text.into(),
                "id" if !text.contains('\0') => self.current.id = Some(text.into()),
                "data" => {
                    self.current.body.push_str(text);
                    self.current.body.push('\n');
                }
                _ => {}
            }
            self.line.clear();
        }
        Ok(notices)
    }

    fn dispatch(&mut self, event: String, id: Option<String>, data: Value) -> Notice {
        let kind = if event == "runner" {
            data["kind"].as_str().unwrap_or_default().to_owned()
        } else {
            event.clone()
        };
        let reads = match event.as_str() {
            "ready" => {
                let after = self.cursor().and_then(|s| s.parse::<u64>().ok());
                let seq = data["seq"].as_u64();
                let resumed = after.is_some_and(|n| {
                    data["after"].as_u64() == Some(n) && seq.is_some_and(|s| s >= n)
                });
                let changed = self.release.as_ref().is_some_and(|r| r != &data["release"]);
                self.release = Some(data["release"].clone());
                self.live = true;
                if !resumed {
                    self.cursor = seq.map(|seq| seq.to_string());
                }
                if !resumed || changed { CATCH_UP } else { &[] }
            }
            "reset" => CATCH_UP,
            "runner" => channels(&kind),
            _ => &[],
        };
        if let Some(value) = &id {
            self.cursor = (!value.is_empty()).then(|| value.clone());
        }
        Notice {
            kind,
            channels: reads.to_vec(),
            data,
            id,
        }
    }
}

/// Calculate reconnect delay with an injected jitter sample for repeatable tests.
/// A normal four-minute rollover needs no backoff.
pub fn reconnect(
    failures: u32,
    live_for: Duration,
    unreachable_for: Option<Duration>,
    jitter: f64,
) -> Duration {
    if live_for >= Duration::from_secs(240) {
        return Duration::ZERO;
    }
    let failures = if live_for >= Duration::from_secs(30) {
        0
    } else {
        failures
    };
    let cap = if unreachable_for.is_some_and(|d| d < Duration::from_secs(90)) {
        2
    } else {
        60
    };
    let base = (1u64 << failures.min(6)).min(cap);
    Duration::from_secs(base).mul_f64(0.5 + jitter.clamp(0.0, 1.0) * 0.5)
}
