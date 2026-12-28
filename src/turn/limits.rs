//! Memory and CPU limits for the turns of a simulated Linux cloud machine.
//!
//! `integrations.turn_limits` supplies every fact about the machine. Kernel
//! readings come from files under `turn-limits` beside the configuration.
//! This plans limits, names scopes and explains a recorded memory kill. It
//! enforces nothing and never contacts a service manager.
mod ceiling;
mod fixture;
mod scope;

pub use ceiling::{Ceiling, GIB, shareable};
pub use fixture::{Fixture, in_unit, membership, oom_kills};
pub use scope::{Owned, Property, Request, WORK_SLICE, Wrapped, job_stem, turn_stem, turn_unit};

use crate::state::Config;
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

/// The failure kind and diagnostic category of a turn stopped at its limit.
pub const CATEGORY: &str = "turn_memory_limit";
pub const DOCKER_SLICE: &str = "/tico.slice/tico-docker.slice";
/// The exit status of a job which was refused before its command started.
pub const NOT_KEPT: i32 = 125;
const LAST_PROCESS: u32 = 1 << 22;

/// An absent field is an absent fact, never a reading of this computer.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    linux: bool,
    cloud: bool,
    systemd: bool,
    /// `TICO_TURN_LIMITS`, `TICO_TURN_MEMORY_MAX` and `TICO_TURN_CPU_QUOTA`.
    switch: String,
    memory_max: Option<String>,
    cpu_quota: Option<String>,
    runner_unit: String,
    /// The runner's simulated cgroup membership.
    process: String,
    /// Where the simulated manager put the work slice, if it made one.
    work_slice: Option<String>,
    ram: Option<u64>,
    cores: u64,
    /// The first synthetic process number. Real ones are never consulted.
    first_process: u32,
}

#[derive(Debug)]
struct Plan {
    ceiling: Ceiling,
    runner_unit: String,
    ram: u64,
    /// The group which holds the turn scopes.
    parent: String,
    /// The memory turns and jobs share, or why nothing bounds them together.
    work: Result<u64, String>,
}

enum State {
    /// Limits do not apply here. There is nothing to report.
    Off,
    /// They should apply and cannot. Turns still run.
    Unavailable(String),
    On(Plan, Fixture),
}

struct Shared {
    state: State,
    next: AtomicU32,
    negotiated: AtomicBool,
}

#[derive(Clone)]
pub struct Limits(Arc<Shared>);

/// What happens to a job once its scope has been requested.
#[derive(Debug, PartialEq, Eq)]
pub enum JobStart {
    Limited { unit: String },
    Unlimited { why: String },
    Refused { why: String },
}

impl JobStart {
    pub fn exit_code(&self) -> Option<i32> {
        matches!(self, Self::Refused { .. }).then_some(NOT_KEPT)
    }
}

impl Settings {
    fn plan(&self, fixture: &Fixture) -> Result<Plan, Option<String>> {
        let switch = self.switch.trim().to_ascii_lowercase();
        let forced = matches!(switch.as_str(), "1" | "on" | "true" | "yes");
        if !self.linux
            || matches!(switch.as_str(), "0" | "off" | "false" | "no")
            || !(forced || self.cloud)
        {
            return Err(None);
        }
        // A hosted sandbox has no manager and bounds its own turns. Only an
        // explicit request for limits makes that worth reporting.
        if !self.systemd {
            return Err(forced.then(|| "systemd does not run this computer".into()));
        }
        let unit = &self.runner_unit;
        if !unit.ends_with(".service") || unit.contains('/') {
            return Err(Some(
                "the runner is not a systemd service (TICO_SYSTEMD_UNIT)".into(),
            ));
        }
        let own = membership(&self.process)
            .filter(|_| in_unit(&self.process, unit))
            .and_then(|path| path.rsplit_once('/'))
            .map(|(parent, _)| parent)
            .ok_or_else(|| Some(format!("the runner is not in {unit}'s cgroup (cgroup v2)")))?;
        let controllers = fixture.read(own, "cgroup.controllers").unwrap_or_default();
        if !controllers.split_whitespace().any(|name| name == "memory") {
            return Err(Some(format!(
                "the memory controller is not delegated to {own} ({controllers:?})"
            )));
        }
        let ram = self
            .ram
            .ok_or_else(|| Some("cannot read MemTotal".to_owned()))?;
        let ceiling = Ceiling::configured(
            ram,
            self.cores,
            self.memory_max.as_deref(),
            self.cpu_quota.as_deref(),
        )
        .map_err(Some)?;
        let (parent, work) = match self.work(fixture, ram) {
            Ok((path, bytes)) => (path, Ok(bytes)),
            Err(why) => (own, Err(why)),
        };
        Ok(Plan {
            ceiling,
            runner_unit: unit.clone(),
            ram,
            parent: parent.to_owned(),
            work,
        })
    }

    /// Docker's share comes first. Believe the slice's own reading, never
    /// the amount which would have been requested for it.
    fn work(&self, fixture: &Fixture, ram: u64) -> Result<(&str, u64), String> {
        let docker = fixture.ceiling(DOCKER_SLICE).unwrap_or(0);
        let most = shareable(ram).saturating_sub(docker);
        if most < GIB {
            return Err("Docker's slice leaves under 1 GB for turns and jobs".into());
        }
        let path = self
            .work_slice
            .as_deref()
            .filter(|path| path.rsplit('/').next() == Some(WORK_SLICE))
            .ok_or_else(|| format!("{WORK_SLICE} has no cgroup"))?;
        let bytes = fixture.ceiling(path)?;
        if bytes > most {
            return Err(format!("{WORK_SLICE} did not take its memory limit"));
        }
        Ok((path, bytes))
    }
}

impl Limits {
    /// Malformed settings are an error in the test. A machine which cannot
    /// limit its turns is a valid result.
    pub fn open(config: &Config) -> Result<Self> {
        let given = &config.integrations["turn_limits"];
        if given.is_null() || given == false {
            return Ok(Self::with(State::Off, 0));
        }
        let settings = Settings::deserialize(given)?;
        ensure!(
            (2..=LAST_PROCESS).contains(&settings.first_process),
            "turn limits need a synthetic process number"
        );
        let fixture = Fixture::open(&config.root().join("turn-limits"))?;
        let state = match settings.plan(&fixture) {
            Ok(plan) => {
                fixture.forget_failed();
                State::On(plan, fixture)
            }
            Err(Some(why)) => State::Unavailable(why),
            Err(None) => State::Off,
        };
        Ok(Self::with(state, settings.first_process))
    }

    fn with(state: State, first: u32) -> Self {
        Self(Arc::new(Shared {
            state,
            next: AtomicU32::new(first),
            negotiated: AtomicBool::new(false),
        }))
    }

    fn on(&self) -> Option<(&Plan, &Fixture)> {
        match &self.0.state {
            State::On(plan, fixture) => Some((plan, fixture)),
            _ => None,
        }
    }

    pub fn active(&self) -> bool {
        self.on().is_some()
    }

    pub fn ceiling(&self) -> Option<Ceiling> {
        self.on().map(|(plan, _)| plan.ceiling)
    }

    /// Whether the hub accepts `turn_memory_limit` as a failure kind.
    pub fn negotiate(&self, supported: bool) {
        self.0.negotiated.store(supported, Ordering::Relaxed);
    }

    /// What the runner says once, at startup.
    pub fn notices(&self) -> Vec<String> {
        let plan = match &self.0.state {
            State::Off => return Vec::new(),
            State::Unavailable(why) => {
                return vec![format!(
                    "turn_limits_unavailable: turns run without memory or CPU limits: {why}"
                )];
            }
            State::On(plan, _) => plan,
        };
        let cpu = match plan.ceiling.cpu_usec {
            Some(usec) => format!("{}% CPU", usec / 10_000),
            None => "no CPU quota".into(),
        };
        let mut lines = vec![format!(
            "turn limits on: {} of memory and {cpu} per turn",
            gigabytes(plan.ceiling.memory_max)
        )];
        if let Err(why) = &plan.work {
            lines.push(format!(
                "turns and jobs have no memory limit together: {why}"
            ));
        }
        lines
    }

    /// Name the scope for a new provider process. A process kept for later
    /// attempts stays in this scope, so its owner must retain the value.
    pub fn launch(&self, attempt: &str) -> Option<Scope> {
        let (plan, _) = self.on()?;
        let process = self.0.next.fetch_add(1, Ordering::Relaxed);
        Some(Scope {
            limits: self.clone(),
            request: Request {
                unit: turn_unit(Some(&turn_stem(attempt)), process),
                process,
                ceiling: plan.ceiling,
                runner_unit: plan.runner_unit.clone(),
                slice: plan.work.is_ok().then(|| WORK_SLICE.to_owned()),
            },
        })
    }

    /// The memory turns and jobs may use together. The slice can change
    /// while the runner is up, so read it again.
    pub fn work_bytes(&self) -> Result<u64, String> {
        let (plan, fixture) = self.on().ok_or("its turns have no memory limit")?;
        let planned = plan.work.clone()?;
        Ok(fixture.ceiling(&plan.parent)?.min(planned))
    }

    /// Docker's share, if it and the work slice leave room for the system.
    pub fn docker_bytes(&self) -> Result<u64, String> {
        let work = self.work_bytes()?;
        let (plan, fixture) = self.on().ok_or("its turns have no memory limit")?;
        let docker = fixture.ceiling(DOCKER_SLICE)?;
        if work
            .checked_add(docker)
            .is_none_or(|sum| sum > shareable(plan.ram))
        {
            return Err(
                "its Docker slice and its work slice together are over 90% of its memory".into(),
            );
        }
        Ok(docker)
    }

    /// Decide whether a job may start, given its simulated membership after
    /// the request. `must` means it was placed here because of its limits.
    pub fn start_job(
        &self,
        id: &str,
        process: u32,
        memory_max: u64,
        membership: &str,
        must: bool,
    ) -> Result<JobStart> {
        ensure!(
            id.bytes().any(|c| c.is_ascii_alphanumeric()) && memory_max > 0,
            "a job needs a scope name and a memory limit"
        );
        let unit = format!("{}-{process}.scope", job_stem(id));
        let kept = self.work_bytes().and_then(|_| {
            let (_, fixture) = self.on().ok_or("its turns have no memory limit")?;
            fixture.contained(membership, &unit)
        });
        Ok(match kept {
            Ok(()) => JobStart::Limited { unit },
            Err(why) if must => JobStart::Refused { why },
            Err(why) => JobStart::Unlimited { why },
        })
    }

    /// Whether this job was stopped at its limit. Reading consumes the
    /// recorded results, so a later start under the same id begins clean.
    pub fn job_killed(&self, id: &str) -> bool {
        self.killed(&Owned::job(id))
    }

    fn killed(&self, owned: &Owned) -> bool {
        self.on().is_some_and(|(plan, fixture)| {
            // Do not short-circuit. Finished records are always consumed.
            fixture.killed(&plan.parent, owned) | fixture.take_failed(owned)
        })
    }
}

/// The scope of one provider process, held for as long as the process is.
#[derive(Clone)]
pub struct Scope {
    limits: Limits,
    request: Request,
}

impl Scope {
    pub fn request(&self) -> &Request {
        &self.request
    }

    /// A killed provider reports whatever its own exit looks like. Replace
    /// that with the recorded cause, and return the diagnostic to keep. The
    /// failure is no quota or sign-in fact and must not be retried as one.
    pub fn explain(&self, attempt: &str, event: &mut Value) -> Option<Value> {
        if event["kind"] != "turn_failed" {
            return None;
        }
        let owned = Owned::turn(attempt, std::slice::from_ref(&self.request.unit));
        if !self.limits.killed(&owned) {
            return None;
        }
        let text = memory_message(self.request.ceiling.memory_max);
        for name in [
            "code",
            "retryable",
            "capacity",
            "auth_rejected",
            "auth_retry",
            "resets_at",
        ] {
            event[name] = Value::Null;
        }
        event["limit"] = json!(false);
        event["error"] = json!(text);
        event["class"] = if self.limits.0.negotiated.load(Ordering::Relaxed) {
            json!(CATEGORY)
        } else {
            Value::Null
        };
        Some(json!({"category":CATEGORY,"end_reason":text}))
    }
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

/// What the bot and the run's history say about a turn over its limit.
pub fn memory_message(memory_max: u64) -> String {
    format!(
        "This turn used more than {} of memory and was stopped: that is the most \
         one turn may use on this computer. Run fewer or smaller processes at once \
         (for example, fewer test workers).",
        gigabytes(memory_max)
    )
}
