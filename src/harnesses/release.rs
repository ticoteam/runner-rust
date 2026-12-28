use super::{Fixture, Receipt, Settings};
use crate::manifest::{Harness, newer};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const DAY: u64 = 86_400;
const RETRY: u64 = 1_800;
const COLD: u64 = 3_600;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Stage {
    version: String,
    daily: bool,
    since: u64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Failure {
    retry_at: u64,
    install_attempts: u32,
    detail: String,
}

#[derive(Default, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Slot {
    managed: Option<String>,
    // None follows the manifest. An empty override explicitly selects latest.
    pub override_pin: Option<String>,
    pub latest: String,
    pub next_check: u64,
    last_used: Option<u64>,
    pub requests: Vec<String>,
    pub staged: Option<Stage>,
    failure: Option<Failure>,
}

impl Slot {
    pub fn seed(fixture: &Fixture) -> Self {
        Self {
            managed: fixture.managed.clone(),
            ..Self::default()
        }
    }

    pub fn current<'a>(
        &'a self,
        settings: &'a Settings,
        spec: &Harness,
    ) -> Option<(&'a str, bool)> {
        let external = settings.fixtures[&spec.id].external.as_deref();
        if !settings.owned
            && let Some(version) = external
        {
            return Some((version, false));
        }
        self.managed
            .as_deref()
            .map(|v| (v, true))
            .or_else(|| external.map(|v| (v, false)))
    }

    fn pin<'a>(&'a self, spec: &'a Harness) -> Option<&'a str> {
        match self.override_pin.as_deref() {
            Some("") => None,
            Some(pin) => Some(pin),
            None if spec.update.policy == "pinned" => Some(&spec.update.pin),
            None => None,
        }
    }

    pub fn status(&self, now: u64) -> Option<(&str, &str)> {
        if self.staged.is_some() {
            return Some(if self.managed.is_none() {
                ("installing", "")
            } else {
                ("updating", "Waiting for a running turn to finish")
            });
        }
        if !self.requests.is_empty() {
            return Some(("queued", "Waiting for its turn"));
        }
        self.failure
            .as_ref()
            .filter(|f| now < f.retry_at)
            .map(|f| ("failed", f.detail.as_str()))
    }

    fn finish(&mut self, pending: &mut VecDeque<Receipt>, state: &str, message: &str) {
        pending.extend(
            self.requests
                .drain(..)
                .map(|id| Receipt::new(id, state, message)),
        );
    }

    pub fn settle(
        &mut self,
        spec: &Harness,
        active: bool,
        off: bool,
        now: u64,
        pending: &mut VecDeque<Receipt>,
    ) {
        if self.staged.as_ref().is_some_and(|stage| stage.daily) && self.pin(spec).is_some() {
            self.staged = None;
        }
        if active {
            self.last_used = Some(now);
            return;
        }
        if off {
            self.finish(
                pending,
                "failed",
                &format!("{} is turned off on this computer", spec.name),
            );
            *self = Self {
                override_pin: self.override_pin.take(),
                ..Self::default()
            };
            return;
        }
        let Some(stage) = &self.staged else { return };
        let owner = !self.requests.is_empty();
        if !owner && self.pin(spec).is_some_and(|pin| pin != stage.version) {
            self.staged = None;
            return;
        }
        if stage.daily
            && self
                .last_used
                .is_some_and(|last| now.saturating_sub(last) < COLD)
            && now.saturating_sub(stage.since) < 2 * DAY
        {
            return;
        }
        let version = self.staged.take().expect("ready stage").version;
        if owner || self.pin(spec).is_none() {
            self.latest.clone_from(&version);
            self.next_check = now.saturating_add(DAY);
        }
        if owner && self.pin(spec).is_some() {
            self.override_pin = Some(version.clone());
        }
        self.failure = None;
        self.finish(pending, "done", &format!("{} is at {version}", spec.name));
        self.managed = Some(version);
    }

    fn automatic_update(&self, spec: &Harness, installed: &str) -> bool {
        match self.pin(spec) {
            Some(pin) => pin != installed,
            None => newer(&self.latest, installed) && spec.held(&self.latest, installed).is_none(),
        }
    }

    pub fn due(&self, spec: &Harness, settings: &Settings, wanted: bool, now: u64) -> bool {
        if spec.install.method.is_empty() || self.failure.as_ref().is_some_and(|f| now < f.retry_at)
        {
            return false;
        }
        match self.current(settings, spec) {
            Some((installed, true)) => {
                self.automatic_update(spec, installed) || now >= self.next_check
            }
            Some((_, false)) => settings.owned && wanted,
            None => wanted,
        }
    }

    pub fn prepare(
        &mut self,
        spec: &Harness,
        settings: &Settings,
        now: u64,
        pending: &mut VecDeque<Receipt>,
    ) {
        let fixture = &settings.fixtures[&spec.id];
        let owner = !self.requests.is_empty();
        if !owner
            && let Some(installed) = self.managed.as_deref()
            && !self.automatic_update(spec, installed)
        {
            if let Some(latest) = &fixture.latest {
                self.latest.clone_from(latest);
            }
            let wait = if settings.owned && fixture.latest.is_none() {
                RETRY
            } else {
                DAY
            };
            self.next_check = now.saturating_add(wait);
            return;
        }
        let pin = if owner { None } else { self.pin(spec) };
        let install = self.managed.is_none();
        let daily = !owner && !install && pin.is_none();
        match fixture.candidate(spec, pin) {
            Ok(version) => {
                self.staged = Some(Stage {
                    version,
                    daily,
                    since: now,
                });
            }
            Err(detail) => {
                let mut attempts = 0;
                let mut wait = RETRY;
                if install {
                    attempts = self
                        .failure
                        .as_ref()
                        .map_or(0, |f| f.install_attempts)
                        .saturating_add(1);
                    wait = (60u64 << (attempts - 1).min(5)).min(RETRY);
                }
                self.finish(pending, "failed", detail);
                self.failure = Some(Failure {
                    retry_at: now.saturating_add(wait),
                    install_attempts: attempts,
                    detail: detail.to_owned(),
                });
            }
        }
    }
}

impl Fixture {
    fn candidate(&self, spec: &Harness, pin: Option<&str>) -> Result<String, &'static str> {
        if spec.install.method.is_empty() {
            return Err("No synthetic installer is configured");
        }
        let target = if let Some(version) = pin {
            version
        } else {
            let latest = self
                .latest
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or("No release is available")?;
            if spec.held(latest, "").is_some() {
                (spec.install.method == "npm")
                    .then(|| spec.version.newest_allowed(&self.versions, latest))
                    .flatten()
                    .ok_or("No supported release below the known-broken release")?
            } else {
                latest
            }
        };
        let version = match self.probe_output.as_deref() {
            Some(output) => spec
                .probe_version(true, output)
                .filter(|v| *v == target)
                .ok_or("The staged version probe did not match the requested release")?,
            None => target,
        };
        if !spec.compatible(version) {
            return Err("The staged release is incompatible");
        }
        Ok(version.to_owned())
    }
}
