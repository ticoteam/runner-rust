//! Release policy for the synthetic supervisor. The sole launch operation is
//! a JSON exchange with the same loopback hub that supplied the desired tag.
use crate::{
    hub::{Hub, Refusal},
    lifecycle::{Follower, Update},
    state::{self, Config},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part<'a> {
    Number(u64),
    Text(&'a str),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Stage<'a> {
    Preview(Vec<Part<'a>>),
    Final,
}

fn version(tag: &str) -> Option<([u64; 3], Stage<'_>)> {
    let tag = tag.trim().trim_start_matches('v');
    let (core, stage) = match tag.split_once('-') {
        None => (tag, Stage::Final),
        Some((core, suffix)) => {
            if suffix.is_empty()
                || !suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            {
                return None;
            }
            let parts = suffix
                .split('.')
                .map(|s| s.parse().map_or(Part::Text(s), Part::Number))
                .collect();
            (core, Stage::Preview(parts))
        }
    };
    let mut numbers = core.split('.');
    let mut triple = [0; 3];
    for n in &mut triple {
        let field = numbers.next()?;
        if !field.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = field.parse().ok()?;
    }
    numbers.next().is_none().then_some((triple, stage))
}

/// Unknown installations can adopt a valid tag. Unknown targets cannot launch.
pub fn behind(installed: &str, target: &str) -> bool {
    version(target).is_some_and(|want| version(installed).is_none_or(|have| have < want))
}

const RETRIES: [u64; 5] = [120, 300, 900, 1800, 3600];

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Status {
    target: String,
    state: String,
    error: String,
    at: f64,
    not_before: Option<f64>,
    deferrals: usize,
    deferred_since: f64,
    deferral_cause: String,
    cause_count: u8,
    disk_free: Option<u64>,
    git_lock: bool,
    launcher: Option<String>,
    updater_running: bool,
}

impl Status {
    fn wait(&self, now: f64, born: f64, active: bool, evidence: &Value) -> bool {
        let age = now - self.at;
        if self.state == "updating" {
            return true;
        }
        if self.state == "blocked"
            && (self.at < born
                || (self.error.starts_with("the checkout has ")
                    && evidence["checkout_clean"] == true))
        {
            return false;
        }
        if self.state == "failed"
            && self.error.starts_with("could not start the update:")
            && self.launcher.as_deref() != Some(launcher(evidence))
        {
            return false;
        }
        if matches!(self.state.as_str(), "blocked" | "idle" | "waiting" | "busy")
            && let Some(until) = self.not_before
        {
            return now < until;
        }
        if self.state == "blocked" && !active && age >= 600.0 {
            return false;
        }
        let space_freed = self
            .disk_free
            .zip(evidence["disk_free"].as_u64())
            .is_some_and(|(baseline, free)| free > baseline);
        matches!(self.state.as_str(), "blocked" | "failed" | "rolled_back")
            && age < 21600.0
            && !space_freed
            && !(self.git_lock && evidence["lock_cleared"] == true)
    }

    fn pause(&mut self, now: f64, reason: &str, transient: bool) {
        let cause = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        let cause: String = cause.chars().take(250).collect();
        if transient || self.cause_count == 0 || !(0.0..=now).contains(&self.deferred_since) {
            self.deferred_since = now;
        }
        self.cause_count = if transient {
            0
        } else if self.deferral_cause == cause {
            self.cause_count.saturating_add(1).min(3)
        } else {
            1
        };
        self.deferrals = self.deferrals.saturating_add(1).min(RETRIES.len());
        let delay = RETRIES[self.deferrals - 1];
        self.at = now;
        self.not_before = Some(now + delay as f64);
        let blocked = self.cause_count >= 3 || now - self.deferred_since >= 7200.0;
        self.state = if blocked { "blocked" } else { "idle" }.into();
        self.error = format!(
            "update {}: {cause}; retrying in {} minutes",
            if blocked { "blocked" } else { "paused" },
            delay / 60
        );
        self.deferral_cause = if transient { String::new() } else { cause };
        self.disk_free = None;
        self.git_lock = false;
        self.launcher = None;
    }
}

fn launcher(settings: &Value) -> &str {
    settings["launcher"].as_str().unwrap_or("synthetic")
}

/// One owner serializes polls, stream hints and the synthetic POST. The
/// lifecycle gate remains the point that admits an idle launch exactly once.
pub struct Policy {
    gate: Follower,
    release: String,
    settings: Value,
    features: Value,
    known: bool,
    active: bool,
    born: f64,
    start: Instant,
    pending: Option<Instant>,
    path: PathBuf,
    status: Status,
}

impl Policy {
    pub fn new(config: &Config) -> Result<Self> {
        ensure!(config.synthetic, "expected a synthetic configuration");
        let root = state::temporary(config.root())?;
        let settings = config.integrations["follow"].clone();
        let release = settings["release"]
            .as_str()
            .unwrap_or("0.5.4")
            .trim()
            .trim_start_matches('v');
        let release = if release.len() <= 100 && version(release).is_some() {
            release
        } else {
            "dev"
        };
        Ok(Self {
            gate: Follower::default(),
            release: release.into(),
            settings,
            features: Value::Null,
            known: false,
            active: false,
            born: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64(),
            start: Instant::now(),
            pending: None,
            path: root.join("update-status.json"),
            status: Status::default(),
        })
    }

    fn now(&self) -> f64 {
        self.born + self.start.elapsed().as_secs_f64()
    }

    pub async fn poll(&mut self, hub: &Hub) -> Result<Option<Value>> {
        match hub.get("runners/desired").await {
            Ok(answer) => {
                self.features = answer["features"].clone();
                // A feature-only response can cross a ready event. An explicit
                // empty version clears the target, a missing version keeps it.
                let target = answer["version"]
                    .as_str()
                    .unwrap_or(&self.status.target)
                    .to_owned();
                self.hint(&target)?;
                Ok(Some(answer))
            }
            Err(error) => {
                if let Some(Refusal {
                    status: 404 | 405, ..
                }) = error.downcast_ref::<Refusal>()
                {
                    self.hint("")?;
                    self.known = false;
                }
                Ok(None)
            }
        }
    }

    pub fn hint(&mut self, target: &str) -> Result<()> {
        if self.gate.state == Update::Updating {
            return Ok(());
        }
        self.known = true;
        let target = if target.len() <= 100 { target } else { "" };
        let now = self.now();
        let mut next = Status {
            target: target.into(),
            state: "idle".into(),
            ..Status::default()
        };
        let mut due = false;
        if target == "next" || behind(&self.release, target) {
            if self.settings["pinned"] == true || self.settings["self_update"] == false {
                next.state = "pinned".into();
                next.error = format!("pinned to this release; the server runs {target}");
            } else if self.settings["supervised"] == false {
                next.state = "blocked".into();
                next.error = "no synthetic supervisor".into();
            } else {
                if self.path.try_exists()? {
                    match state::read::<Status>(&self.path) {
                        Ok(saved) if saved.updater_running => {
                            next.state = "updating".into();
                            next.at = now;
                        }
                        Ok(saved) if saved.target == target => next = saved,
                        Ok(_) => (),
                        Err(_) => {
                            next.pause(now, "unreadable update status", false);
                            state::write(&self.path, &next)?;
                        }
                    }
                }
                if next.state == "updating" && now - next.at >= 900.0 {
                    next = Status {
                        target: target.into(),
                        state: "failed".into(),
                        at: now,
                        error: "the update stopped without an outcome".into(),
                        ..Status::default()
                    };
                    state::write(&self.path, &next)?;
                }
                due = !next.wait(now, self.born, self.active, &self.settings);
                if due {
                    next.state = "waiting".into();
                    next.error.clear();
                }
            }
        }
        if due {
            self.pending.get_or_insert_with(Instant::now);
        } else {
            self.pending = None;
        }
        self.gate.decide(self.gate.observe(), due);
        self.status = next;
        Ok(())
    }

    pub fn draining(&self) -> bool {
        self.pending.is_some() || self.status.state == "updating"
    }

    /// Older hubs keep their claim window even while side jobs are closed.
    pub fn blocks_turns(&self) -> bool {
        self.status.state == "updating"
            || self.pending.is_some_and(|start| {
                self.features["runner_drain"] == true || start.elapsed().as_secs() >= 1200
            })
    }

    pub fn allow_claim(&mut self, busy: bool) -> Result<bool> {
        self.active = busy;
        if self.status.state == "updating" {
            return Ok(false);
        }
        if busy && let Some(start) = self.pending {
            let elapsed = start.elapsed().as_secs();
            let modern = self.features["runner_drain"] == true;
            let timeout = self.settings["drain_timeout_seconds"].as_u64();
            let minimum = if modern { 600 } else { 1800 };
            if self.features["planned_drain"] != true
                && timeout.is_some_and(|n| n > 0 && elapsed >= n.max(minimum))
            {
                self.status.pause(self.now(), "work still running", true);
                state::write(&self.path, &self.status)?;
                self.gate.defer(self.gate.observe());
                self.pending = None;
                return Ok(true);
            }
            return Ok(!self.blocks_turns());
        }
        Ok(self.gate.allow_claim(busy))
    }

    pub async fn launch(&mut self, hub: &Hub) -> Result<bool> {
        if self.gate.state != Update::Updating {
            return Ok(false);
        }
        self.pending = None;
        let message = json!({"release":self.status.target});
        let reply = hub.post("synthetic/update", &message, "").await;
        let accepted = reply.as_ref().is_ok_and(|v| v["accepted"] == true);
        self.gate.finished(accepted);
        if accepted {
            self.status.state = "updating".into();
            return Ok(true);
        }

        let reply = reply.unwrap_or_default();
        let reason = reply["error"]
            .as_str()
            .unwrap_or("synthetic launch refused");
        let now = self.now();
        match reply["state"].as_str() {
            Some(state @ ("failed" | "rolled_back" | "blocked")) => {
                self.status = Status {
                    target: self.status.target.clone(),
                    state: state.into(),
                    at: now,
                    error: reason.chars().take(300).collect(),
                    disk_free: reply["disk_free"].as_u64(),
                    git_lock: reply["git_lock"] == true,
                    launcher: Some(launcher(&self.settings).into()),
                    ..Status::default()
                };
            }
            _ => self.status.pause(now, reason, false),
        }
        state::write(&self.path, &self.status)?;
        Ok(false)
    }

    pub fn fields(&self, body: &mut Value) {
        if !self.known {
            return;
        }
        body["release"] = json!(self.release);
        body["kind"] = json!(if cfg!(target_os = "macos") {
            "mac"
        } else {
            "linux"
        });
        if self.features["runner_commit"] == true
            && let Some(commit) = self.settings["commit"].as_str()
            && matches!(commit.len(), 40 | 64)
            && commit
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            body["commit"] = json!(commit);
        }
        if self.features["runner_entry"] == true {
            match self.settings["entry"].as_str() {
                Some("runner") => body["entry"] = json!("runner"),
                None | Some("runner_support") => body["entry"] = json!("runner_support"),
                _ => (),
            }
        }
        let status = &self.status;
        let state = if status.state == "busy" {
            "waiting"
        } else {
            &status.state
        };
        let error: String = status.error.chars().take(300).collect();
        body["update"] = json!({"state":state,"target":status.target,"error":error});
    }
}
