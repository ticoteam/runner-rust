//! Release policy for the synthetic supervisor. The sole launch operation is
//! a JSON exchange with the same loopback hub that supplied the desired tag.
mod docker;
#[cfg(test)]
mod races;

use crate::{
    hub::{Hub, Refusal},
    lifecycle::{Follower, Update},
    state::{self, Config},
};
use anyhow::{Result, ensure};
use docker::{Reply, Sidecar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
use uuid::Uuid;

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

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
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
    #[serde(skip)]
    unsaved: bool,
}

impl Status {
    fn save(&mut self, path: &std::path::Path) {
        const WARNING: &str = " (retry time was not saved)";
        if self.unsaved && self.error.ends_with(WARNING) {
            self.error.truncate(self.error.len() - WARNING.len());
        }
        self.unsaved = state::write(path, self).is_err();
        if self.unsaved {
            self.error.push_str(WARNING);
        }
    }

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

/// An observation is valid only for the policy instance that requested it.
pub struct Check {
    owner: Uuid,
    revision: u64,
    target: String,
    reply: Reply,
}

/// One owner applies observations. Status requests can overlap a launch,
/// but the lifecycle gate admits only one POST when the runner goes idle.
pub struct Policy {
    gate: Follower,
    owner: Uuid,
    revision: u64,
    replacement: Option<(String, Reply)>,
    accepted: bool,
    sidecar: Option<Sidecar>,
    main_busy: bool,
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
        let mut sidecar = (settings["kind"] == "docker").then(|| Sidecar {
            path: root.join("docker-update-hold.json"),
            enabled: settings["sidecar"] != false,
            memory: None,
        });
        // Restore before the first request, even if the hub itself is down.
        let mut status = Status::default();
        if let Some(docker) = &mut sidecar
            && let Some(reason) = docker.hold(&Reply::Offline, false)
        {
            status.state = "updating".into();
            status.error = reason;
        }
        let mut policy = Self {
            gate: Follower::default(),
            owner: Uuid::new_v4(),
            revision: 0,
            replacement: None,
            accepted: false,
            sidecar,
            main_busy: false,
            release: release.into(),
            settings,
            features: Value::Null,
            known: false,
            active: false,
            born: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64(),
            start: Instant::now(),
            pending: None,
            path: root.join("update-status.json"),
            status,
        };
        if policy.sidecar.is_none()
            && (policy.settings["updater_running"] == true
                || matches!(policy.read_status(), Ok(Some(status)) if status.updater_running))
        {
            policy.status.state = "updating".into();
        }
        Ok(policy)
    }

    fn now(&self) -> f64 {
        self.born + self.start.elapsed().as_secs_f64()
    }

    fn read_status(&self) -> Result<Option<Status>> {
        match self.path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Ok(meta) if meta.is_file() && meta.len() <= 1024 * 1024 => (),
            _ => anyhow::bail!("expected a small synthetic update status"),
        }
        let value: Value = state::read(&self.path)?;
        ensure!(value.is_object(), "expected a synthetic update object");
        Ok(Some(serde_json::from_value(value)?))
    }

    fn native_status(&self, next: &mut Status, now: f64) -> Result<bool> {
        let saved = self.read_status();
        if self.settings["updater_running"] == true
            || matches!(&saved, Ok(Some(status)) if status.updater_running)
        {
            next.state = "updating".into();
            next.at = now;
            return Ok(false);
        }
        let fault = if self.settings["updater_check_error"] == true {
            Some("cannot check the synthetic updater")
        } else if saved.is_err() {
            Some("unreadable update status")
        } else {
            None
        };
        match saved {
            Ok(Some(status)) if status.target == next.target => *next = status,
            Ok(None) | Err(_) if self.status.target == next.target && self.status.unsaved => {
                *next = self.status.clone();
                next.save(&self.path);
            }
            _ => (),
        }
        if let Some(reason) = fault {
            if next.not_before.is_none_or(|until| now >= until) {
                next.pause(now, reason, false);
                // A directory in the status slot may prevent replacement.
                // Keep the in-memory cooldown and leave admission open.
                next.save(&self.path);
            }
            return Ok(false);
        }
        if next.state == "updating" && now - next.at >= 900.0 {
            *next = Status {
                target: next.target.clone(),
                state: "failed".into(),
                at: now,
                error: "the update stopped without an outcome".into(),
                ..Status::default()
            };
            next.save(&self.path);
        }
        Ok(!next.wait(now, self.born, self.active, &self.settings))
    }

    pub async fn poll(&mut self, hub: &Hub) -> Result<Option<Value>> {
        match hub.get("runners/desired").await {
            Ok(answer) => {
                self.features = answer["features"].clone();
                self.main_busy = answer["main_busy"] == true;
                // A feature-only response can cross a ready event. An explicit
                // empty version clears the target, a missing version keeps it.
                let target = answer["version"]
                    .as_str()
                    .unwrap_or(&self.status.target)
                    .to_owned();
                self.observe(hub, &target).await?;
                Ok(Some(answer))
            }
            Err(error) => {
                if let Some(Refusal {
                    status: 404 | 405, ..
                }) = error.downcast_ref::<Refusal>()
                {
                    self.observe(hub, "").await?;
                    self.known = false;
                }
                Ok(None)
            }
        }
    }

    pub async fn observe(&mut self, hub: &Hub, target: &str) -> Result<()> {
        let check = self.check(hub, target).await;
        self.finish_check(check)
    }

    /// Capture the decision revision before waiting for the loopback sidecar.
    pub fn check(&self, hub: &Hub, target: &str) -> impl Future<Output = Check> + use<> {
        let owner = self.owner;
        let revision = self.revision;
        let enabled = self.sidecar.as_ref().is_some_and(|s| s.enabled);
        let hub = hub.clone();
        let target = target.to_owned();
        async move {
            let reply = if enabled {
                Sidecar::status(&hub).await
            } else {
                Reply::Missing
            };
            Check {
                owner,
                revision,
                target,
                reply,
            }
        }
    }

    pub fn finish_check(&mut self, check: Check) -> Result<()> {
        ensure!(check.owner == self.owner, "foreign synthetic update check");
        self.decide(check.revision, &check.target, check.reply)
    }

    /// A synchronous hint supplies no sidecar evidence.
    pub fn hint(&mut self, target: &str) -> Result<()> {
        let reply = if self.sidecar.as_ref().is_some_and(|s| s.enabled) {
            Reply::Offline
        } else {
            Reply::Missing
        };
        self.decide(self.revision, target, reply)
    }

    fn decide(&mut self, revision: u64, target: &str, reply: Reply) -> Result<()> {
        let target = if target.len() <= 100 { target } else { "" };
        let committed = self.gate.state == Update::Updating;
        let stale = revision != self.revision || committed || self.accepted;
        let hold = self
            .sidecar
            .as_mut()
            .and_then(|sidecar| sidecar.hold(&reply, stale));
        let outcome = self.sidecar.as_ref().and_then(|_| {
            reply.outcome(target, &self.release, self.settings["disk_free"].as_u64())
        });
        if stale {
            if committed && revision == self.revision {
                // Keep the POST bound to its original target. If it fails,
                // reconsider the latest replacement before admitting work.
                let pulling = matches!(outcome, Some(("updating", _)));
                self.replacement =
                    (target != self.status.target || pulling).then(|| (target.into(), reply));
                self.revision += 1;
            }
            // A launch, timeout or newer observation wins. Evidence of an
            // active updater is the one reason to tighten admission anyway.
            if self.status.state != "updating"
                && (hold.is_some() || matches!(outcome, Some(("updating", _))))
            {
                self.hold_claims(hold.unwrap_or_default());
            }
            return Ok(());
        }
        self.revision += 1;
        self.known = true;
        let now = self.now();
        let mut next = Status {
            target: target.into(),
            state: "idle".into(),
            ..Status::default()
        };
        let mut due = false;
        if let Some(reason) = hold {
            next.state = "updating".into();
            next.error = reason;
        } else if target == "next" || behind(&self.release, target) {
            if self.settings["pinned"] == true || self.settings["self_update"] == false {
                next.state = "pinned".into();
                next.error = format!("pinned to this release; the server runs {target}");
            } else if self.sidecar.is_some() {
                if let Some((state, message)) = outcome {
                    next.state = state.into();
                    next.error = message;
                } else {
                    due = true;
                    next.state = "waiting".into();
                }
            } else if self.settings["supervised"] == false {
                next.state = "blocked".into();
                next.error = "no synthetic supervisor".into();
            } else {
                due = self.native_status(&mut next, now)?;
                if due {
                    next.state = "waiting".into();
                    next.error.clear();
                }
            }
        }
        if due && self.status.target == target {
            self.pending.get_or_insert_with(Instant::now);
        } else {
            self.pending = due.then(Instant::now);
        }
        self.gate.decide(self.gate.observe(), due);
        self.status = next;
        Ok(())
    }

    fn hold_claims(&mut self, reason: String) {
        self.pending = None;
        self.gate.decide(self.gate.observe(), false);
        self.status.state = "updating".into();
        self.status.error = reason;
        self.revision += 1;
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
        if !busy && self.main_busy && self.pending.is_some() {
            return Ok(false);
        }
        if !busy && self.pending.is_some() {
            // The updater may have acquired the synthetic lock or saved
            // a restart hold while the last turn was finishing.
            if let Some(sidecar) = &mut self.sidecar {
                if let Some(reason) = sidecar.hold(&Reply::Offline, true) {
                    self.hold_claims(reason);
                    return Ok(false);
                }
            } else {
                let target = self.status.target.clone();
                self.decide(self.revision, &target, Reply::Missing)?;
                if self.status.state == "updating" {
                    return Ok(false);
                }
            }
        }
        if busy && let Some(start) = self.pending {
            let elapsed = start.elapsed().as_secs();
            let modern = self.features["runner_drain"] == true;
            let timeout = self.settings["drain_timeout_seconds"].as_u64();
            let minimum = if modern { 600 } else { 1800 };
            if self.sidecar.is_none()
                && self.features["planned_drain"] != true
                && timeout.is_some_and(|n| n > 0 && elapsed >= n.max(minimum))
            {
                return self.timeout(self.revision);
            }
            return Ok(!self.blocks_turns());
        }
        let allowed = self.gate.allow_claim(busy);
        if self.gate.state == Update::Updating {
            self.revision += 1;
            self.pending = None;
            self.status.state = "updating".into();
        }
        Ok(allowed)
    }

    fn timeout(&mut self, revision: u64) -> Result<bool> {
        if revision != self.revision {
            return Ok(!self.draining());
        }
        self.status.pause(self.now(), "work still running", true);
        self.status.save(&self.path);
        self.gate.defer(self.gate.observe());
        self.pending = None;
        self.revision += 1;
        Ok(true)
    }

    /// Only a local launch decision needs a POST. An updater observed
    /// running elsewhere can also hold claims without granting a launch.
    pub(crate) fn launch_pending(&self) -> bool {
        self.gate.state == Update::Updating
    }

    pub async fn launch(&mut self, hub: &Hub) -> Result<bool> {
        if !self.launch_pending() {
            return Ok(false);
        }
        let before = if self.sidecar.is_none() {
            self.read_status().ok().flatten()
        } else {
            None
        };
        let message = json!({"release":self.status.target});
        let reply = hub.post("synthetic/update", &message, "").await;
        let code = reply
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<Refusal>())
            .map(|r| r.status);
        let accepted = reply.as_ref().is_ok_and(|v| v["accepted"] == true)
            || (self.sidecar.is_some() && code == Some(409));
        self.gate.finished(accepted);
        self.revision += 1;
        let replacement = self.replacement.take();
        if accepted {
            self.accepted = true;
            self.status.state = "updating".into();
            return Ok(true);
        }

        let offline = reply.is_err();
        let reply = reply.unwrap_or_default();
        let reason = reply["error"]
            .as_str()
            .unwrap_or("synthetic launch refused");
        let now = self.now();
        if self.sidecar.is_some() {
            let reason = match code {
                Some(0) => "the updater did not answer".into(),
                Some(status) => format!("the updater answered {status}"),
                None if offline => "the updater did not answer".into(),
                None => reason.to_string(),
            };
            self.status.state = "failed".into();
            self.status.at = now;
            self.status.error = format!("could not start the update: {reason}");
            self.status.launcher = Some(launcher(&self.settings).into());
        } else if let Some(state @ ("failed" | "rolled_back" | "blocked")) = reply["state"].as_str()
        {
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
        } else {
            self.status.pause(now, reason, false);
        }
        // A later status written by the simulator owns the file. In
        // particular, a failed POST is not proof the updater did not start.
        if self.sidecar.is_none()
            && let Ok(Some(saved)) = self.read_status()
            && (saved.updater_running || before.as_ref() != Some(&saved))
        {
            if saved.updater_running || saved.state == "updating" {
                self.hold_claims(String::new());
            } else if saved.target == self.status.target {
                self.status = saved;
            }
        } else {
            self.status.save(&self.path);
        }
        if let Some(sidecar) = &mut self.sidecar
            && let Some(reason) = sidecar.hold(&Reply::Offline, true)
        {
            // A queued answer can predate the restart evidence. Only a
            // fresh check may acknowledge a hold after the POST failed.
            if let Some((target, _)) = replacement {
                self.status.target = target;
            }
            self.hold_claims(reason);
        } else if let Some((target, reply)) = replacement {
            self.decide(self.revision, &target, reply)?;
        }
        Ok(false)
    }

    pub fn fields(&self, body: &mut Value) {
        if !self.known {
            return;
        }
        body["release"] = json!(self.release);
        body["kind"] = json!(if self.sidecar.is_some() {
            "docker"
        } else if cfg!(target_os = "macos") {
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
