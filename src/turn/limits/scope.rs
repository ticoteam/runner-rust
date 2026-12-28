//! Scope names and the request a service manager would receive. These are
//! inert values. Nothing in this crate sends them or executes a wrapper.
use super::Ceiling;
use anyhow::{Context, Result, ensure};

pub const WORK_SLICE: &str = "tico-work.slice";
const TURN: &str = "tico-turn";
const JOB: &str = "tico-job";

fn stem(kind: &str, id: &str) -> String {
    let id: String = id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(40)
        .collect();
    format!("{kind}-{id}")
}

pub fn turn_stem(attempt: &str) -> String {
    stem(TURN, attempt)
}

pub fn job_stem(job: &str) -> String {
    stem(JOB, job)
}

/// Text which is not one of our turn stems is never used as a unit name.
pub fn turn_unit(stem: Option<&str>, process: u32) -> String {
    let stem = stem
        .filter(|name| {
            name.starts_with(TURN) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        .unwrap_or(TURN);
    format!("{stem}-{process}.scope")
}

pub(super) fn ours(unit: &str) -> bool {
    unit.ends_with(".scope")
        && [TURN, JOB].iter().any(|kind| {
            unit.strip_prefix(kind)
                .is_some_and(|rest| rest.starts_with('-'))
        })
}

/// The scopes whose memory kill belongs to one attempt or job: all those
/// under its own stem, and the exact scope of any process it reused.
#[derive(Clone, Debug)]
pub struct Owned {
    prefix: String,
    kept: Vec<String>,
}

impl Owned {
    pub fn turn(attempt: &str, kept: &[String]) -> Self {
        Self {
            prefix: format!("{}-", turn_stem(attempt)),
            kept: kept.to_vec(),
        }
    }

    pub fn job(id: &str) -> Self {
        Self {
            prefix: format!("{}-", job_stem(id)),
            kept: Vec::new(),
        }
    }

    pub fn contains(&self, unit: &str) -> bool {
        let Some(name) = unit.strip_suffix(".scope") else {
            return false;
        };
        self.kept.iter().any(|kept| kept == unit)
            || name.strip_prefix(&self.prefix).is_some_and(|process| {
                !process.is_empty() && process.bytes().all(|c| c.is_ascii_digit())
            })
    }
}

pub struct Property {
    pub name: &'static str,
    pub signature: &'static str,
    pub value: Vec<String>,
}

/// One transient scope holding one process, ended along with the runner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub unit: String,
    pub process: u32,
    pub ceiling: Ceiling,
    pub runner_unit: String,
    pub slice: Option<String>,
}

impl Request {
    pub fn properties(&self) -> Vec<Property> {
        let one = |name, signature, value: String| Property {
            name,
            signature,
            value: vec![value],
        };
        let list = |name, signature, value: String| Property {
            name,
            signature,
            value: vec!["1".into(), value],
        };
        let mut all = vec![
            list("PIDs", "au", self.process.to_string()),
            one("MemoryMax", "t", self.ceiling.memory_max.to_string()),
            // End the whole scope, never just the largest process in it.
            one("OOMPolicy", "s", "stop".into()),
            list("BindsTo", "as", self.runner_unit.clone()),
            one("Description", "s", "Tico turn".into()),
        ];
        if let Some(usec) = self.ceiling.cpu_usec {
            all.push(one("CPUQuotaPerSecUSec", "t", usec.to_string()));
        }
        if let Some(slice) = &self.slice {
            all.push(one("Slice", "s", slice.clone()));
        }
        all
    }

    /// The method call in busctl's argument form, for comparison only.
    pub fn arguments(&self, address: &str) -> Vec<String> {
        let properties = self.properties();
        let mut args = vec![format!("--address={address}")];
        args.extend(
            [
                "--timeout=5",
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                "ssa(sv)a(sa(sv))",
                &self.unit,
                "fail",
            ]
            .map(str::to_owned),
        );
        args.push(properties.len().to_string());
        for property in properties {
            args.extend([property.name.to_owned(), property.signature.to_owned()]);
            args.extend(property.value);
        }
        args.push("0".into()); // No auxiliary units.
        args
    }
}

/// The limits which would precede a provider's command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrapped {
    pub ceiling: Ceiling,
    pub runner_unit: String,
    pub address: String,
    pub shared: bool,
    pub command: Vec<String>,
}

impl Wrapped {
    pub fn encode(&self) -> Vec<String> {
        let mut args = vec![
            self.ceiling.memory_max.to_string(),
            self.ceiling.cpu_usec.unwrap_or(0).to_string(),
            self.runner_unit.clone(),
            self.address.clone(),
        ];
        args.extend(self.shared.then(|| WORK_SLICE.to_owned()));
        args.push("--".into());
        args.extend(self.command.iter().cloned());
        args
    }

    /// Refuse anything encode could not have written.
    pub fn decode(args: &[String]) -> Result<Self> {
        let end = args
            .iter()
            .position(|arg| arg == "--")
            .context("missing command separator")?;
        let (memory, cpu, runner_unit, address, shared) = match &args[..end] {
            [memory, cpu, unit, address] => (memory, cpu, unit, address, false),
            [memory, cpu, unit, address, slice] if slice == WORK_SLICE => {
                (memory, cpu, unit, address, true)
            }
            _ => anyhow::bail!("invalid turn scope arguments"),
        };
        let command = args[end + 1..].to_vec();
        let memory_max: u64 = memory.parse().context("invalid memory limit")?;
        let cpu: u64 = cpu.parse().context("invalid CPU quota")?;
        ensure!(
            memory_max > 0 && !command.is_empty(),
            "a turn scope needs a memory limit and a command"
        );
        Ok(Self {
            ceiling: Ceiling {
                memory_max,
                cpu_usec: (cpu > 0).then_some(cpu),
            },
            runner_unit: runner_unit.clone(),
            address: address.clone(),
            shared,
            command,
        })
    }
}
