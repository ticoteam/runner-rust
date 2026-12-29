//! Assignment and import requests go through the normal loopback client. The
//! only provider commands here are the runner's fixed printf and false fixtures.
use super::{SideJobs, SideState, close, meetings};
use crate::{
    hub::{Hub, Refusal},
    jobs::process::fake,
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Default)]
pub(super) struct Schedule {
    next: u64,
    failures: u32,
}

impl Schedule {
    fn advance(&mut self, now: u64, interval: u64, success: bool) {
        let delay = if success {
            self.failures = 0;
            interval
        } else {
            let delay = 60 << self.failures.min(3);
            self.failures = self.failures.saturating_add(1);
            interval.min(delay)
        };
        self.next = now.saturating_add(delay);
    }
}

pub(super) fn moment(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.to_utc())
}

pub(super) fn text(field: &Value, limit: usize) -> String {
    field
        .as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(limit)
        .collect()
}

#[derive(Debug)]
pub(super) struct Fault(pub &'static str);
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Fault {}

fn error_status(source: &str, error: &anyhow::Error) -> Value {
    let code = error.downcast_ref::<Fault>().map_or("sync_error", |e| e.0);
    if source == "close" {
        let code = if code == "missing_credentials" {
            "missing_key"
        } else {
            "sync_error"
        };
        return json!({"state":"error","error_code":code});
    }
    // Never include command output, a provider message or the hub error detail.
    let message = match code {
        "missing_credentials" => "The credential file on this computer is missing or incomplete",
        "auth_failed" => "The tool refused the credential",
        "forbidden" => "The credential lacks a scope or the account lacks a plan feature",
        "rate_limited" => "The tool asked us to slow down",
        "bad_response" => "The tool returned something unreadable",
        "hub_rejected" => "The Tico server refused the import",
        "provider_error" => "The tool returned an error",
        _ => "The sync failed",
    };
    json!({"state":"error","error_code":code,"message":message})
}

async fn command(root: &Path, source: &str, fixture: &Value) -> Result<Value> {
    let stdout = fixture
        .get("stdout")
        .context(Fault("missing_credentials"))?;
    let args = if fixture["exit"].as_i64().unwrap_or_default() == 0 {
        format!("echo {stdout}")
    } else {
        "false".to_owned()
    };
    let mut cmd = fake(root, &args, source, false)?;
    let output = cmd.kill_on_drop(true).output().await?;
    ensure!(output.status.success(), Fault("provider_error"));
    let data: Value = serde_json::from_slice(&output.stdout).context(Fault("bad_response"))?;
    if let Some(code) = data["http_status"].as_u64().filter(|n| *n >= 400) {
        return Err(Fault(match code {
            401 => "auth_failed",
            403 => "forbidden",
            429 => "rate_limited",
            _ => "provider_error",
        })
        .into());
    }
    Ok(data)
}

pub(super) struct Uploader<'a> {
    pub hub: &'a Hub,
    pub now: DateTime<Utc>,
    owner: Option<String>,
}

impl Uploader<'_> {
    async fn owner(&mut self) -> Result<String> {
        if self.owner.is_none() {
            let config = self
                .hub
                .get("config")
                .await
                .context(Fault("hub_rejected"))?;
            let owner = text(&config["owner_email"], 320).to_lowercase();
            ensure!(!owner.is_empty(), Fault("hub_rejected"));
            self.owner = Some(owner);
        }
        Ok(self.owner.clone().unwrap_or_default())
    }

    pub async fn file(&mut self, mut body: Value) -> Result<bool> {
        let path = if body["source"] == "close" {
            "imports/transcripts"
        } else {
            "meetings/import"
        };
        if body["owner_email"].as_str().is_none_or(str::is_empty) {
            body["owner_email"] = json!(self.owner().await?);
        }
        let reply = match self.hub.post(path, &body, "").await {
            Ok(reply) => reply,
            Err(error)
                if error
                    .downcast_ref::<Refusal>()
                    .is_some_and(|r| r.code == "not_found") =>
            {
                if body["source"] == "granola" {
                    return Ok(false);
                }
                let owner = self.owner().await?;
                ensure!(body["owner_email"] != owner, Fault("hub_rejected"));
                body["owner_email"] = json!(owner);
                self.hub
                    .post(path, &body, "")
                    .await
                    .context(Fault("hub_rejected"))?
            }
            Err(_) => return Err(Fault("hub_rejected").into()),
        };
        ensure!(reply["changed"].is_boolean(), Fault("hub_rejected"));
        Ok(reply["changed"] == true
            && (path == "imports/transcripts" || reply["status"] != "deleted"))
    }
}

impl SideJobs {
    /// Preserve the state-only tick for existing local fixtures. Networked
    /// service passes require an explicit side_commands object.
    pub async fn tick_hub(&mut self, now: u64, input: &Value, hub: &Hub) -> Result<Value> {
        let commands = &input["side_commands"];
        if !commands.is_object() {
            return self.tick(now, input).await;
        }
        let mut control = json!({});
        for field in ["pushed", "hinted", "crash", "reload", "close"] {
            control[field] = input[field].clone();
        }
        if self.poll_due(now, input["hinted"] == true, input["pushed"] == true) {
            match hub.get("runners/importers").await {
                Ok(answer)
                    if answer["importers"]
                        .as_array()
                        .is_some_and(|v| v.len() < 1000) =>
                {
                    control["importers"] = answer["importers"].clone();
                }
                Err(error)
                    if error
                        .downcast_ref::<Refusal>()
                        .is_some_and(|r| r.status == 403) =>
                {
                    control["status"] = json!(403);
                }
                _ => control["status"] = json!(503),
            }
        }
        let mut result = self.tick(now, &control).await?;
        let root = self
            .root
            .as_deref()
            .context("side commands need a synthetic state directory")?;
        let at = input["side_now"]
            .as_str()
            .and_then(moment)
            .unwrap_or_else(Utc::now);
        for service in self.services.values().filter(|s| s.process.is_some()) {
            for source in &service.sources {
                if source != "close" && control["status"] == 503 {
                    continue;
                }
                let schedule = self.schedule.entry(source.clone()).or_default();
                if now < schedule.next {
                    continue;
                }
                let interval = match source.as_str() {
                    "zoom" | "google-meet" => 600,
                    _ => 300,
                };
                let path = format!("imports/sources/{source}/status");
                let sync = async {
                    let data = command(root, source, &commands[source]).await?;
                    let mut db = SideState::open(root)?;
                    let mut upload = Uploader {
                        hub,
                        now: at,
                        owner: None,
                    };
                    if source == "close" {
                        let body = close::run(&mut db, &mut upload, &data).await?;
                        hub.post(&path, &body, "").await?;
                        Ok(body)
                    } else {
                        let imported = meetings::run(&mut db, &mut upload, source, &data).await?;
                        Ok::<_, anyhow::Error>(json!({"state":"ok","imported":imported}))
                    }
                }
                .await;
                schedule.advance(now, interval, sync.is_ok());
                let mut status = sync.unwrap_or_else(|error| error_status(source, &error));
                if source == "close" && status["state"] == "error" {
                    status["pending"] = json!(SideState::open(root)?.close_pending(100)?.len());
                }
                if source != "close" || status["state"] == "error" {
                    let _ = hub.post(&path, &status, "").await;
                }
                result["sync"][source.as_str()] = status;
            }
        }
        Ok(result)
    }
}
