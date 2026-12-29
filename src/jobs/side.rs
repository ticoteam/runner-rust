use super::{
    SideState,
    process::{Group, side_child},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

mod close;
mod meetings;
mod sync;

pub fn backoff(code: i32, seconds: u64, failures: u32) -> (u32, u64) {
    if code == 0 {
        return (0, 5);
    }
    let count = if seconds >= 120 {
        0
    } else {
        failures.saturating_add(1)
    };
    let delay = 10 << count.saturating_sub(1).min(5);
    (count, delay.min(300))
}

#[derive(Default)]
struct Service {
    process: Option<Group>,
    started: u64,
    failures: u32,
    retry: u64,
    sources: Vec<String>,
}

impl Service {
    async fn halt(&mut self) {
        if let Some(mut process) = self.process.take() {
            process.halt(Duration::from_secs(30)).await;
        }
    }

    async fn exited(&mut self, name: &str, input: &Value) -> Result<Option<i32>> {
        let Some(proc) = &mut self.process else {
            return Ok(None);
        };
        if let Some(status) = proc.child.try_wait()? {
            self.process.take();
            return Ok(Some(status.code().unwrap_or(-1)));
        }
        if input["crash"] == name || input["reload"] == name {
            self.halt().await;
            return Ok(Some(if input["crash"] == name { 1 } else { 0 }));
        }
        Ok(None)
    }
}

/// A synthetic service host. The caller supplies poll answers, hints and a
/// monotonic clock. An unsuccessful poll preserves the previous assignment.
#[derive(Default)]
pub struct SideJobs {
    root: Option<PathBuf>,
    asked: Option<(u64, bool)>,
    hinted: bool,
    schedule: BTreeMap<String, sync::Schedule>,
    services: BTreeMap<&'static str, Service>,
}

impl SideJobs {
    pub fn new(root: &Path) -> Result<Self> {
        Ok(Self {
            root: Some(crate::state::temporary(root)?),
            ..Self::default()
        })
    }

    pub fn poll_due(&self, now: u64, hinted: bool, pushed: bool) -> bool {
        hinted
            || self.hinted
            || self.asked.is_none_or(|(last, relayed)| {
                now.saturating_sub(last) >= if pushed && relayed { 300 } else { 60 }
            })
    }

    pub fn hint(&mut self) {
        self.hinted = true;
    }

    pub async fn tick(&mut self, now: u64, input: &Value) -> Result<Value> {
        let pushed = input["pushed"] == true;
        let poll = self.poll_due(now, input["hinted"] == true, pushed);
        self.hinted = false;
        let mut events = Vec::new();
        let mut reports = BTreeMap::new();
        for name in ["importers", "close-calls"] {
            let service = self.services.entry(name).or_default();
            if let Some(code) = service.exited(name, input).await? {
                let (count, delay) =
                    backoff(code, now.saturating_sub(service.started), service.failures);
                service.failures = count;
                service.retry = now.saturating_add(delay);
                if code != 0 {
                    for source in &service.sources {
                        let mut body = json!({"state":"error","error_code":"sync_error"});
                        if name == "importers" {
                            body["message"] = json!(
                                "The importers job on this computer stopped; it is restarting."
                            );
                        }
                        events.push(
                            json!({"path":format!("imports/sources/{source}/status"), "body":body}),
                        );
                    }
                }
            }

            let mut available = true;
            if name == "importers" && poll {
                match input["status"].as_u64().unwrap_or(200) {
                    403 => {
                        service.sources.clear();
                        self.asked = Some((now, pushed));
                    }
                    200 if input["importers"].is_array() => {
                        let values = input["importers"].as_array().unwrap();
                        ensure!(values.len() < 1000, "oversized importer list");
                        service.sources = values
                            .iter()
                            .filter_map(|item| item["source"].as_str())
                            .filter(|source| matches!(*source, "zoom" | "granola" | "google-meet"))
                            .map(str::to_owned)
                            .collect();
                        self.asked = Some((now, pushed));
                    }
                    _ => {
                        self.asked = None;
                        available = false;
                    }
                }
            }
            if name == "close-calls" {
                service.sources = if input["close"] == true {
                    vec!["close".into()]
                } else {
                    vec![]
                };
            }

            if service.sources.is_empty() {
                service.halt().await;
            } else if available && service.process.is_none() && now >= service.retry {
                service.process = Some(side_child()?);
                service.started = now;
            }
            if service.process.is_none() {
                self.schedule
                    .retain(|key, _| (key == "close") != (name == "close-calls"));
            }
            reports.insert(
                name,
                json!({
                    "running":service.process.is_some(), "retry_at":service.retry,
                    "failures":service.failures, "sources":service.sources
                }),
            );
        }
        let mut output = json!({"polled":poll,"services":reports,"reports":events});
        if let Some(batch) = input.get("side_results") {
            let root = self.root.as_deref().ok_or_else(|| {
                anyhow::anyhow!("side results require a synthetic state directory")
            })?;
            let imports = &self.services["importers"];
            let sources = if imports.process.is_some() {
                imports.sources.as_slice()
            } else {
                &[]
            };
            let close = self.services["close-calls"].process.is_some();
            output["side_results"] = SideState::open(root)?.apply(batch, sources, close)?;
        }
        Ok(output)
    }

    pub async fn shutdown(&mut self) {
        for service in self.services.values_mut() {
            service.halt().await;
        }
    }
}
