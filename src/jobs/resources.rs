//! Synthetic readings come only from local configuration. The same snapshot
//! drives reporting and admission. Nothing here touches the host or Docker.
use super::{Job, Jobs, Probes, Registry};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Fixture {
    work_bytes: Option<u64>,
    swap_bytes: u64,
    pids_max: Option<u64>,
    turn_bytes: u64,
    separate_user: bool,
    docker_access: Option<bool>,
    docker_bytes: Option<u64>,
    residue: usize,
    scope_failed: bool,
}

pub(super) struct Resources {
    probe: Probes,
    why: &'static str,
    budget: Option<u64>,
    scope_failed: bool,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            probe: Probes::default(),
            why: "plain job isolation not checked",
            budget: None,
            scope_failed: false,
        }
    }
}

impl From<Fixture> for Resources {
    fn from(f: Fixture) -> Self {
        // A work_bytes reading stands for a bounded synthetic slice. Tests
        // can invalidate it by allowing swap or removing the task limit.
        let work = f
            .work_bytes
            .filter(|&n| n > 0 && f.swap_bytes == 0 && f.pids_max != Some(0));
        let why = match (work, f.separate_user, f.docker_access) {
            (None, _, _) => "no bounded work slice",
            (_, true, _) => "jobs run as another user",
            (_, _, None) => "Docker access unknown",
            (_, _, Some(true)) => "a job reaches Docker",
            (_, _, Some(false)) => "",
        };
        let docker = f
            .docker_bytes
            .filter(|&n| n > 0 && work.is_some() && f.docker_access == Some(true));
        Self {
            probe: Probes {
                work_bytes: work,
                docker_bytes: docker,
                residue: f.residue,
            },
            why,
            budget: work.map(|n| n.saturating_sub(f.turn_bytes)),
            scope_failed: f.scope_failed,
        }
    }
}

impl Resources {
    pub(super) fn docker(&self) -> bool {
        self.probe.docker_bytes.is_some_and(|n| n > 0) && self.probe.residue == 0
    }

    pub(super) fn report(&self, closing: bool) -> Value {
        json!({
            "plain": self.why.is_empty(), "why": self.why,
            "work_bytes": self.probe.work_bytes, "closing": closing,
            "docker": self.docker(), "docker_bytes": self.probe.docker_bytes,
            "residue": self.probe.residue,
        })
    }
}

impl Jobs {
    /// Direct legacy test readings do not attest plain job isolation.
    pub fn probes(&self, readings: Probes) {
        self.registry.lock().unwrap().resources = Resources {
            probe: readings,
            ..Resources::default()
        };
    }

    pub fn configure_compute(&self, fixture: &Value) -> Result<()> {
        if fixture.is_null() || fixture == false {
            self.probes(Probes {
                work_bytes: Some(32 << 30),
                ..Probes::default()
            });
        } else {
            ensure!(fixture.is_object(), "expected a compute fixture");
            let reading: Fixture = serde_json::from_value(fixture.clone())?;
            self.registry.lock().unwrap().resources = reading.into();
        }
        Ok(())
    }

    pub fn offers_plain(&self) -> bool {
        self.registry.lock().unwrap().resources.why.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Reservation {
    bytes: u64,
    pub(super) scope_failed: bool,
}

impl Registry {
    /// Called with the registry locked until insertion. Registration's Drop
    /// releases both the reservation and any Docker hold, even on cancellation.
    pub(super) fn reserve(&self, job: &Job) -> Result<Reservation> {
        let limits = &self.resources;
        if job.docker == Some(true) {
            ensure!(limits.docker(), "Docker unavailable");
            ensure!(!self.active.values().any(|a| a.docker), "Docker occupied");
        } else if !limits.why.is_empty() {
            // A v1 plain assignment can still run on an unproved computer.
            return Ok(Reservation::default());
        }
        let Some(mut free) = limits.budget else {
            // Direct Docker test readings predate the shared slice fixture.
            return Ok(Reservation::default());
        };
        for other in self.active.values() {
            free = free.saturating_sub(other.reservation.bytes);
        }
        let bytes = (job.memory_gb.unwrap_or(1.) * (1u64 << 30) as f64).ceil();
        ensure!(
            (1.0..u64::MAX as f64).contains(&bytes) && bytes as u64 <= free,
            "insufficient work slice memory"
        );
        Ok(Reservation {
            bytes: bytes as u64,
            scope_failed: limits.scope_failed,
        })
    }
}
