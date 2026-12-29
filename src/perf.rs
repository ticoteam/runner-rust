//! Synthetic performance diagnostics. Only fixture data can enter the sampler.
//! There is no filesystem, process enumeration or system metrics backend.

use crate::hub::{Hub, Refusal};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{self, Instant};

const MINUTE: Duration = Duration::from_secs(60);
const CAPACITY: usize = 10;

fn tenth(n: f64) -> f64 {
    (n * 10.).round() / 10.
}

fn counter(text: &str, field: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        if parts.next()? != field {
            return None;
        }
        parts.next()?.parse().ok()
    })
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

impl Memory {
    pub fn linux(meminfo: &str) -> Self {
        let read = |key| counter(meminfo, key).and_then(|kb| kb.checked_mul(1024));
        let total = read("MemTotal:").unwrap_or_default();
        let free = read("MemAvailable:")
            .or_else(|| read("MemFree:"))
            .unwrap_or_default();
        let swap_total = read("SwapTotal:").unwrap_or_default();
        Self {
            total,
            used: total.saturating_sub(free),
            swap_total,
            swap_used: swap_total.saturating_sub(read("SwapFree:").unwrap_or(swap_total)),
        }
    }

    pub fn mac(total: u64, vm: &str, swap: &str) -> Self {
        let page_size = vm
            .split_once("page size of ")
            .and_then(|(_, tail)| tail.split_whitespace().next()?.parse().ok())
            .unwrap_or(4096);
        let entries = vm
            .lines()
            .filter_map(|line| {
                let (key, n) = line.split_once(':')?;
                Some((key, n.trim().trim_end_matches('.').parse::<u64>().ok()?))
            })
            .collect::<BTreeMap<_, _>>();
        let pages = |key| entries.get(key).copied().unwrap_or(0);
        let used = pages("Anonymous pages")
            .saturating_sub(pages("Pages purgeable"))
            .saturating_add(pages("Pages wired down"))
            .saturating_add(pages("Pages occupied by compressor"))
            .saturating_mul(page_size);
        let swap_bytes = |key: &str| {
            let mut fields = swap.split_whitespace();
            fields.find(|&word| word == key)?;
            if fields.next()? != "=" {
                return None;
            }
            let mib = fields.next()?.strip_suffix('M')?.parse::<f64>().ok()?;
            Some((mib * 1_048_576.) as u64)
        };
        Self {
            total,
            used: used.min(total),
            swap_total: swap_bytes("total").unwrap_or_default(),
            swap_used: swap_bytes("used").unwrap_or_default(),
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cpu {
    pub total: u64,
    pub busy: u64,
}

impl Cpu {
    pub fn linux(stat: &str) -> Option<Self> {
        let mut header = stat.lines().next()?.split_whitespace();
        if header.next()? != "cpu" || header.clone().nth(3).is_none() {
            return None;
        }
        let mut cpu = Self::default();
        // Ignore guest counters, which duplicate time already counted in user and nice.
        for (i, token) in header.take(8).enumerate() {
            let ticks = token.parse::<u64>().ok()?;
            cpu.total = cpu.total.checked_add(ticks)?;
            if !matches!(i, 3 | 4) {
                cpu.busy = cpu.busy.checked_add(ticks)?;
            }
        }
        Some(cpu)
    }
}

#[derive(Debug)]
pub struct Process {
    pid: u32,
    birth: u64,
    cpu_ms: u64,
    rss: u64,
    executable: String,
}

impl Process {
    /// Input is an executable label only. Never supply argv.
    pub fn new(pid: u32, birth: u64, cpu_ms: u64, rss: u64, label: &str) -> Self {
        let executable = label
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '.' | '_' | '+' | '-'))
            .take(40)
            .collect();
        Self {
            pid,
            birth,
            cpu_ms,
            rss,
            executable,
        }
    }

    pub fn linux(pid: u32, stat: &str, hz: u64, page_bytes: u64) -> Option<Self> {
        let (_, rest) = stat.split_once('(')?;
        let (label, columns) = rest.rsplit_once(')')?;
        let mut fields = columns.split_whitespace();
        fields.nth(1)?.parse::<u64>().ok()?; // ppid
        let user = fields.nth(9)?.parse::<u64>().ok()?;
        let system = fields.next()?.parse::<u64>().ok()?;
        let birth = fields.nth(6)?.parse().ok()?;
        let rss = fields
            .nth(1)?
            .parse::<u64>()
            .ok()?
            .checked_mul(page_bytes)?;
        let ms = user.checked_add(system)?.checked_mul(1000)? / hz.max(1);
        Some(Self::new(pid, birth, ms, rss, label))
    }

    /// Synthetic ps columns pid, ppid, rss, time and comm.
    pub fn mac(row: &str) -> Option<Self> {
        let mut fields = row.split_whitespace();
        let pid = fields.next()?.parse().ok()?;
        fields.next()?.parse::<u32>().ok()?;
        let rss = fields.next()?.parse::<u64>().ok()?.checked_mul(1024)?;
        let time = fields.next()?;
        let (days, hms) = time.split_once('-').unwrap_or(("0", time));
        let day_seconds = days.parse::<u64>().ok()?.checked_mul(86400)?;
        let rest = hms
            .split(':')
            .try_fold(0., |v, part| Some(v * 60. + part.parse::<f64>().ok()?))?;
        let ms = (day_seconds as f64 + rest) * 1000.;
        if !ms.is_finite() || ms < 0. {
            return None;
        }
        let label = fields.collect::<Vec<_>>().join(" ");
        Some(Self::new(pid, 0, ms as u64, rss, &label))
    }
}

fn pressure(text: &str, class: &str, key: &str) -> Option<f64> {
    let line = text
        .lines()
        .find(|row| row.split_whitespace().next() == Some(class))?;
    let n = line
        .split_whitespace()
        .find_map(|token| token.strip_prefix(key))?
        .parse()
        .ok()?;
    (0.0..=100.0).contains(&n).then_some(n)
}

/// Docker fixture, with cgroup v2 counters. No quota means all visible cores.
#[derive(Default, Debug)]
pub struct Container {
    memory: Option<(u64, u64)>,
    cpu_us: Option<u64>,
    cores: Option<f64>,
    psi: Option<f64>,
}

impl Container {
    pub fn parse(
        memory_max: &str,
        current: &str,
        memory_stat: &str,
        memory_pressure: &str,
        cpu_max: &str,
        cpu_stat: &str,
    ) -> Self {
        let memory = memory_max
            .trim()
            .parse::<u64>()
            .ok()
            .zip(current.trim().parse::<u64>().ok())
            .map(|(limit, bytes)| {
                (
                    limit,
                    bytes.saturating_sub(counter(memory_stat, "inactive_file").unwrap_or(0)),
                )
            });
        let mut quota = cpu_max.split_whitespace().map(|s| s.parse::<u64>().ok());
        let cores = quota
            .next()
            .flatten()
            .zip(quota.next().flatten())
            .filter(|&(q, p)| q > 0 && p > 0)
            .map(|(q, p)| q as f64 / p as f64);
        Self {
            memory,
            cores,
            cpu_us: counter(cpu_stat, "usage_usec"),
            psi: pressure(memory_pressure, "some", "avg10="),
        }
    }
}

#[derive(Default, Debug)]
pub enum Platform {
    #[default]
    Linux,
    Sandbox,
    Docker(Container),
    Mac,
}

#[derive(Default, Debug)]
pub struct Resources {
    pub platform: Platform,
    pub cores: usize,
    pub load: Option<[f64; 3]>,
    pub host: Memory,
    pub memory_pressure: String,
    pub io_pressure: String,
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct MemoryReading {
    pub mem_pct: Option<f64>,
    pub psi_some10: Option<f64>,
}

impl MemoryReading {
    /// Only Linux samples gate a launch. A fixture can model another OS
    /// without changing the native platform or the diagnostic snapshot.
    pub(crate) fn for_admission(fixture: &Value) -> Self {
        let native = std::env::consts::OS;
        if fixture["platform"].as_str().unwrap_or(native) != "linux" {
            return Self::default();
        }
        Self {
            mem_pct: fixture["mem_pct"].as_f64(),
            psi_some10: fixture["psi_some10"].as_f64(),
        }
    }
}

#[test]
fn admission_uses_native_platform_for_an_unlabelled_fixture() {
    let fixture = json!({"mem_pct":98,"psi_some10":25});
    let expected = if cfg!(target_os = "linux") {
        MemoryReading {
            mem_pct: Some(98.),
            psi_some10: Some(25.),
        }
    } else {
        MemoryReading::default()
    };
    assert_eq!(MemoryReading::for_admission(&fixture), expected);
}

impl Resources {
    fn container(&self) -> Option<&Container> {
        match &self.platform {
            Platform::Docker(c) => Some(c),
            _ => None,
        }
    }

    fn limited(&self) -> Option<(u64, u64)> {
        self.container()?
            .memory
            .filter(|&(limit, _)| self.host.total == 0 || limit < self.host.total)
    }

    fn memory(&self) -> (u64, u64) {
        let (total, used) = self.limited().unwrap_or((self.host.total, self.host.used));
        (total, used.min(total))
    }

    fn has_pressure(&self) -> bool {
        matches!(self.platform, Platform::Linux | Platform::Docker(_))
    }

    pub fn io_psi(&self) -> Option<f64> {
        if !self.has_pressure() {
            return None;
        }
        pressure(&self.io_pressure, "full", "avg300=")
    }

    pub fn reading(&self) -> MemoryReading {
        let (total, used) = self.memory();
        let psi_some10 = if self.has_pressure() {
            self.limited()
                .and_then(|_| self.container()?.psi)
                .or_else(|| pressure(&self.memory_pressure, "some", "avg10="))
        } else {
            None
        };
        MemoryReading {
            mem_pct: (total > 0).then(|| 100. * used as f64 / total as f64),
            psi_some10,
        }
    }

    pub fn snapshot(&self, at: u64, active: usize) -> Value {
        json!({
            "at": at as f64, "running_turns": active,
            "mem_pct": self.reading().mem_pct.map(tenth),
            "cpu_pct": self.load.map(|v| tenth(100. * v[0] / self.cores.max(1) as f64))
        })
    }
}

/// Admission can share a one-second reading without enabling diagnostic reports.
#[derive(Default)]
pub struct AdmissionCache(Mutex<Option<(Duration, MemoryReading)>>);

impl AdmissionCache {
    pub fn get(&self, now: Duration, read: impl FnOnce() -> MemoryReading) -> MemoryReading {
        let mut guard = self.0.lock().unwrap();
        if let Some((then, value)) = *guard
            && now
                .checked_sub(then)
                .is_some_and(|age| age < Duration::from_secs(1))
        {
            return value;
        }
        let value = read();
        *guard = Some((now, value));
        value
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    pub total: u64,
    pub free: u64,
}

#[derive(Default, Debug)]
pub struct Frame {
    pub at: u64,
    pub resources: Resources,
    pub processes: Vec<Process>,
    pub cpu: Option<Cpu>,
    pub state: Option<Disk>,
    pub projects: Option<Disk>,
}

#[derive(Default)]
struct Baseline {
    instant: Duration,
    cpu: Option<Cpu>,
    container_us: Option<u64>,
    times: BTreeMap<(u32, u64), u64>,
}

#[derive(Default)]
struct Group {
    cpu: f64,
    rss: u64,
    count: usize,
}

fn ranking(groups: BTreeMap<&str, Group>) -> Vec<Value> {
    // Both stable sorts start in lexical order to break ties deterministically.
    let mut compute: Vec<_> = groups.iter().filter(|(_, g)| g.cpu >= 1.).collect();
    compute.sort_by(|(_, a), (_, b)| b.cpu.total_cmp(&a.cpu));
    compute.truncate(8);
    let mut memory: Vec<_> = groups.iter().collect();
    memory.sort_by_key(|(_, g)| std::cmp::Reverse(g.rss));
    for row in memory.into_iter().take(4) {
        if !compute.iter().any(|(name, _)| *name == row.0) {
            compute.push(row);
        }
    }
    compute
        .into_iter()
        .map(|(name, g)| json!({"name":name, "cpu":tenth(g.cpu), "mem":g.rss, "count":g.count}))
        .collect()
}

#[derive(Default)]
pub struct Sampler(Option<Baseline>);

impl Sampler {
    /// The interval clock is independent of the sample's Unix timestamp.
    pub fn sample(&mut self, now: Duration, active: usize, frame: &Frame) -> Option<Value> {
        let r = &frame.resources;
        let container_us = r.container().and_then(|c| c.cpu_us);
        let old = self.0.replace(Baseline {
            instant: now,
            cpu: frame.cpu,
            container_us,
            times: frame
                .processes
                .iter()
                .map(|p| ((p.pid, p.birth), p.cpu_ms))
                .collect(),
        })?;
        let ms = now.checked_sub(old.instant)?.as_millis() as f64;
        if ms == 0. {
            return None;
        }
        let cores = r.cores.max(1);
        let mut sum = 0.;
        let mut groups = BTreeMap::<&str, Group>::new();
        for p in &frame.processes {
            let previous = old
                .times
                .get(&(p.pid, p.birth))
                .copied()
                .unwrap_or_default();
            let rate =
                (100. * p.cpu_ms.saturating_sub(previous) as f64 / ms).min(100. * cores as f64);
            sum += rate;
            if !p.executable.is_empty() {
                let group = groups.entry(&p.executable).or_default();
                group.cpu += rate;
                group.rss = group.rss.saturating_add(p.rss);
                group.count += 1;
            }
        }
        let container_rate = old.container_us.zip(container_us).map(|(a, b)| {
            let quota = r.container().and_then(|c| c.cores).unwrap_or(cores as f64);
            100. * b.saturating_sub(a) as f64 / (1000. * ms * quota)
        });
        let host_rate = old
            .cpu
            .zip(frame.cpu)
            .filter(|(a, b)| b.total > a.total)
            .map(|(a, b)| 100. * b.busy.saturating_sub(a.busy) as f64 / (b.total - a.total) as f64);
        let cpu = container_rate.or(host_rate).unwrap_or(sum / cores as f64);
        let limited = r.limited().is_some();
        let container = limited || container_rate.is_some();
        let mut disks = Vec::new();
        for (label, disk) in [
            ("state", frame.state),
            (
                "projects",
                frame.projects.filter(|d| Some(*d) != frame.state),
            ),
        ] {
            if let Some(disk) = disk {
                disks.push(json!({"volume":label,"total_bytes":disk.total,"free_bytes":disk.free}));
            }
        }
        let mut report = json!({
            "at":frame.at as f64, "interval_s":MINUTE.as_secs(), "active":active,
            "scope":if container {"container"} else {"host"},
            "cores":cores, "cpu":tenth(cpu.clamp(0.,100.)),
            "procs":ranking(groups), "disk":disks,
        });
        if container {
            report["memory_scope"] = json!(if limited { "container" } else { "host" });
        }
        if let Some(values) = r.load {
            report["load"] = json!(values.map(tenth));
        }
        let (total, used) = r.memory();
        if total > 0 {
            report["mem_total"] = json!(total);
            report["mem_used"] = json!(used);
        }
        if let Some(n) = r.reading().psi_some10 {
            report["mem_psi"] = json!(tenth(n));
        }
        if let Some(n) = r.io_psi() {
            report["io_psi"] = json!(tenth(n));
        }
        if r.host.swap_total > 0 {
            report["load_swap_total"] = json!(r.host.swap_total);
            report["load_swap_used"] = json!(r.host.swap_used);
            if !matches!(r.platform, Platform::Mac) {
                report["swap_total"] = json!(r.host.swap_total);
                report["swap_used"] = json!(r.host.swap_used);
            }
        }
        Some(report)
    }
}

/// One in-flight request at a time. Transient failures keep the newest ten samples.
#[derive(Default)]
pub struct Reports {
    sampler: Sampler,
    pending: Vec<Value>,
    resume: Duration,
}

impl Reports {
    pub fn reset(&mut self) {
        self.pending.clear();
        self.sampler = Sampler::default();
    }

    pub fn tick(
        &mut self,
        now: Duration,
        active: usize,
        read: impl FnOnce() -> Frame,
    ) -> Option<Value> {
        if now < self.resume {
            return None;
        }
        let value = self.sampler.sample(now, active, &read())?;
        if self.pending.len() == CAPACITY {
            self.pending.remove(0);
        }
        self.pending.push(value);
        Some(json!({"samples":self.pending}))
    }

    pub fn finish(&mut self, now: Duration, status: u16) {
        match status {
            404 | 405 => {
                self.resume = now.saturating_add(Duration::from_secs(600));
                self.reset();
            }
            200..=299 | 409 | 422 => self.pending.clear(),
            _ => {}
        }
    }
}

struct State {
    enabled: watch::Sender<bool>,
    active: AtomicUsize,
    origin: Instant,
}

#[derive(Clone)]
pub struct Diagnostics(Arc<State>);

impl Default for Diagnostics {
    fn default() -> Self {
        Self(Arc::new(State {
            enabled: watch::channel(false).0,
            active: AtomicUsize::new(0),
            origin: Instant::now(),
        }))
    }
}

// Fixed fixture epoch, load, storage and counters, independent of the test machine.
const EPOCH: u64 = 1_700_000_000;

fn fixture_resources() -> Resources {
    Resources {
        cores: 2,
        load: Some([0.5, 0.4, 0.3]),
        host: Memory {
            total: 1 << 30,
            used: 1 << 28,
            ..Memory::default()
        },
        ..Resources::default()
    }
}

fn fixture(now: Duration) -> Frame {
    let ms = now.as_millis() as u64;
    let disk = Disk {
        total: 4 << 30,
        free: 3 << 30,
    };
    Frame {
        at: EPOCH + now.as_secs(),
        resources: fixture_resources(),
        processes: vec![Process::new(1, 0, ms / 2, 1 << 25, "synthetic-runner")],
        cpu: Some(Cpu {
            total: 2 * ms,
            busy: ms / 2,
        }),
        state: Some(disk),
        projects: Some(disk),
    }
}

impl Diagnostics {
    pub fn set_enabled(&self, enabled: bool) {
        self.0.enabled.send_if_modified(|current| {
            let changed = *current != enabled;
            *current = enabled;
            changed
        });
    }

    pub fn set_active(&self, count: usize) {
        self.0.active.store(count, Ordering::Relaxed);
    }

    pub fn with_snapshot(&self, mut body: Value, supported: bool) -> Value {
        if supported && *self.0.enabled.borrow() {
            let at = EPOCH + self.0.origin.elapsed().as_secs();
            body["load_snapshot"] =
                fixture_resources().snapshot(at, self.0.active.load(Ordering::Relaxed));
        }
        body
    }

    pub async fn run(self, hub: Hub, mut shutdown: watch::Receiver<bool>) {
        let mut enabled = self.0.enabled.subscribe();
        let mut reports = Reports::default();
        let mut timer = time::interval(MINUTE);
        timer.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        while !*shutdown.borrow() {
            tokio::select! {
                biased;
                result = shutdown.changed() => {
                    if result.is_err() { break; }
                }
                _ = enabled.changed() => {
                    reports.reset();
                    timer.reset_immediately();
                }
                _ = timer.tick(), if *enabled.borrow() => {
                    let now = self.0.origin.elapsed();
                    let active = self.0.active.load(Ordering::Relaxed);
                    let Some(body) = reports.tick(now, active, || fixture(now)) else { continue };
                    let result = tokio::select! {
                        biased;
                        _ = shutdown.changed() => break,
                        _ = enabled.changed() => {
                            reports.reset();
                            timer.reset_immediately();
                            continue;
                        }
                        result = hub.post("runners/performance", &body, "") => result,
                    };
                    let status = match result {
                        Ok(_) => 200,
                        Err(e) => e.downcast_ref::<Refusal>().map_or(0, |r| r.status),
                    };
                    reports.finish(self.0.origin.elapsed(), status);
                }
            }
        }
    }
}
