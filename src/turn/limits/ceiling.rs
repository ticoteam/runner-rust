//! How much of a machine one turn may use. Arithmetic on supplied numbers.

pub const GIB: u64 = 1 << 30;
const LEAST: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ceiling {
    pub memory_max: u64,
    /// CPU microseconds per second of wall time. None means no quota.
    pub cpu_usec: Option<u64>,
}

/// What turns, jobs and Docker may hold together. The rest is for the
/// runner and the system.
pub fn shareable(ram: u64) -> u64 {
    ram / 10 * 9
}

impl Ceiling {
    /// Most of the machine, but never all of it. The 4 GiB floor gives way
    /// on a machine too small to spare it.
    pub fn for_machine(ram: u64, cores: u64) -> Self {
        Self {
            memory_max: (ram / 10 * 6).max(4 * GIB).min(shareable(ram)),
            cpu_usec: Some(cores.max(1).saturating_mul(750_000)),
        }
    }

    /// Blank overrides keep the defaults. An unreadable one is an error, so
    /// a typo never silently becomes a different limit.
    pub fn configured(
        ram: u64,
        cores: u64,
        memory: Option<&str>,
        cpu: Option<&str>,
    ) -> Result<Self, String> {
        let mut ceiling = Self::for_machine(ram, cores);
        if let Some(text) = given(memory) {
            ceiling.memory_max =
                size(text, ram)
                    .filter(|&bytes| bytes >= LEAST)
                    .ok_or_else(|| {
                        format!("TICO_TURN_MEMORY_MAX={text} is not a size of at least 256M")
                    })?;
        }
        if let Some(text) = given(cpu) {
            ceiling.cpu_usec = quota(text).ok_or_else(|| {
                format!("TICO_TURN_CPU_QUOTA={text} is not a percentage such as 600%")
            })?;
        }
        Ok(ceiling)
    }
}

fn given(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn percent(text: &str) -> Option<f64> {
    let number: f64 = text.strip_suffix('%')?.trim().parse().ok()?;
    (number.is_finite() && number > 0.).then_some(number)
}

// The float cast is safe only below this bound.
fn whole(value: f64) -> Option<u64> {
    (0.0..u64::MAX as f64)
        .contains(&value)
        .then_some(value as u64)
}

fn size(text: &str, ram: u64) -> Option<u64> {
    if text.ends_with('%') {
        let share = percent(text).filter(|&n| n <= 100.)?;
        return whole(ram as f64 * share / 100.);
    }
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (amount, unit) = text.split_at(end);
    let shift = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 0,
        "K" | "KB" => 10,
        "M" | "MB" => 20,
        "G" | "GB" => 30,
        "T" | "TB" => 40,
        _ => return None,
    };
    whole(amount.parse::<f64>().ok()? * (1u64 << shift) as f64)
}

/// The outer None is an error. The inner None removes the quota.
fn quota(text: &str) -> Option<Option<u64>> {
    if text == "0" || text.eq_ignore_ascii_case("off") {
        return Some(None);
    }
    let usec = whole(percent(text)? * 10_000.)?;
    (usec > 0).then_some(Some(usec))
}
