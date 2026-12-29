//! Synthetic disk-pressure lifecycle. The only filesystem authority is a new private
//! TempDir. Capacity, assignments, process holds and provider results are inputs.
mod boundaries;
mod checkout;
mod folders;
mod inventory;
mod protected;
mod repository;
mod safety;

use crate::placement::Lane;
pub use checkout::Evidence;
use chrono::{DateTime, Utc};
use inventory::Kind;
pub(crate) use inventory::rebuildable;
pub use repository::{Fetch, Fetches};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const GIB: u64 = 1 << 30;
const DAY: u64 = 86400;
const BATCH: usize = 10;

pub fn low_mark(total: u64) -> u64 {
    (total / 100 * 15).clamp(10 * GIB, 40 * GIB).min(total / 4)
}

pub fn sweep_mark(total: u64) -> u64 {
    total / 100 * 35
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sweep {
    Low,
    Daily,
    Generated,
}

/// All paths are relative to the fixture root, except server worktree rows
/// (workspace relative). A missing process or assignment list means unknown.
#[derive(Default, Clone, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub now: u64,
    pub files: BTreeMap<PathBuf, String>,
    pub held: Option<BTreeSet<PathBuf>>,
    pub assigned: Option<BTreeSet<String>>,
    pub keep: BTreeSet<PathBuf>,
    pub mounts: BTreeSet<PathBuf>,
    /// Synthetic mountinfo text whose mount points are rooted at the fixture.
    /// A damaged table means unknown, and nothing in the fixture is removed.
    pub mount_table: Option<String>,
    #[serde(skip)]
    mounts_unknown: bool,
    pub worktrees: Vec<Value>,
    pub queued_links: BTreeSet<String>,
    pub busy_bots: BTreeSet<String>,
    pub busy_tasks: BTreeSet<String>,
    #[serde(skip)]
    pub active_lanes: Vec<Lane>,
    pub locked: BTreeSet<PathBuf>,
    /// Fake Git confirms a clean checkout, with all work preserved at origin.
    pub published: BTreeSet<PathBuf>,
    pub tracked: BTreeSet<PathBuf>,
    /// Only a newly created disposable Git fixture can supply this inventory.
    #[serde(skip)]
    pub evidence: Evidence,
    pub sessions: Vec<Session>,
    /// Simulated return values for managed base clone worktree pruning.
    pub git_reclaimed: BTreeMap<PathBuf, u64>,
    pub builder: Option<Builder>,
    /// Additional simulated volumes, keyed by home, tmp or docker.
    pub volumes: BTreeMap<String, Volume>,
}

#[derive(Clone, Deserialize)]
pub struct Session {
    pub bot: String,
    pub task: String,
    pub closed: bool,
    pub idle_seconds: u64,
}

#[derive(Clone, Deserialize)]
pub struct Builder {
    pub dedicated: bool,
    pub elapsed_seconds: u64,
    pub reclaimed_bytes: u64,
}

#[derive(Clone, Deserialize)]
pub struct Volume {
    /// Zero denotes the workspace volume.
    pub device: u64,
    pub before: u64,
    pub after: u64,
}

impl Snapshot {
    /// Add the supervisor's live turns without replacing fixture exclusions.
    pub fn protect_lanes<'a>(&mut self, lanes: impl IntoIterator<Item = &'a Lane>) {
        self.active_lanes.extend(lanes.into_iter().cloned());
    }

    fn busy(&self, bot: &str, task: &str) -> bool {
        self.busy_bots.contains(bot)
            || self.busy_tasks.contains(task)
            || self
                .active_lanes
                .iter()
                .any(|lane| lane.blocks(bot, task) || (!task.is_empty() && lane.on_task(task)))
    }

    pub fn from_fixture(value: &Value) -> io::Result<Self> {
        let mut snapshot: Self = serde_json::from_value(value.clone())?;
        if value.get("now").is_none() {
            snapshot.now = Utc::now().timestamp().max(0) as u64;
        }
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn validate(&self) -> io::Result<()> {
        if self.total_bytes == 0
            || self.free_bytes > self.total_bytes
            || DateTime::<Utc>::from_timestamp(self.now as i64, 0).is_none()
            || self.now > i64::MAX as u64
            || self.files.len() > 4096
            || self.files.values().map(String::len).sum::<usize>() > 8 * 1024 * 1024
            || self.files.keys().any(|p| !safety::seed_path(p))
            || self
                .mount_table
                .as_ref()
                .is_some_and(|t| t.len() > 1024 * 1024)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid disk fixture",
            ));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Ledger {
    removed: BTreeMap<Kind, (u64, u64, u64)>,
    retained: BTreeMap<(Kind, &'static str), (u64, u64)>,
    gain: u64,
}

impl Ledger {
    fn retain(&mut self, kind: Kind, why: &'static str, bytes: u64) {
        let entry = self.retained.entry((kind, why)).or_default();
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(bytes);
    }

    fn add(&mut self, snapshot: &Snapshot, kind: Kind, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let reclaimed = bytes.min(snapshot.total_bytes - snapshot.free_bytes - self.gain);
        self.gain += reclaimed;
        let item = self.removed.entry(kind).or_default();
        item.0 += 1;
        item.1 = item.1.saturating_add(bytes);
        item.2 += reclaimed;
    }

    fn readiness(&self, reading: &Snapshot) -> Value {
        let before = reading.free_bytes;
        let after = before + self.gain;
        let low = low_mark(reading.total_bytes);
        let mut volumes =
            vec![json!({"name":"workspace","free_before_bytes":before,"free_after_bytes":after})];
        let mut seen = BTreeSet::from([0]);
        for name in ["home", "tmp", "docker"] {
            if let Some(volume) = reading.volumes.get(name)
                && seen.insert(volume.device)
            {
                volumes.push(json!({"name":name,"free_before_bytes":volume.before,"free_after_bytes":volume.after}));
            }
        }
        let mut freed = 0u64;
        let classes: Vec<_> = self
            .removed
            .iter()
            .map(|(kind, (count, bytes, gain))| {
                freed = freed.saturating_add(*bytes);
                json!({"kind":kind,"count":count,"bytes":bytes,"reclaimed_bytes":gain})
            })
            .collect();
        let at = DateTime::<Utc>::from_timestamp(reading.now as i64, 0)
            .unwrap()
            .to_rfc3339();
        let mut report = json!({
            "at":at, "free_before_bytes":before, "free_after_bytes":after, "low_bytes":low,
            "freed_bytes":freed, "classes":classes, "still_low":after < low, "volumes":volumes
        });
        if !self.retained.is_empty() {
            let mut rows: Vec<_> = self.retained.iter().collect();
            rows.sort_by_key(|(_, (count, bytes))| Reverse((*bytes, *count)));
            report["blocked"] = Value::Array(rows.into_iter().take(5).map(|((kind,cause),(count,bytes))| {
                json!({"kind":kind,"cause":cause,"count":count,"bytes":bytes})
            }).collect());
        }
        report
    }
}

pub fn without_details(mut report: Value) -> Value {
    if let Some(fields) = report.as_object_mut() {
        fields.remove("volumes");
        fields.remove("blocked");
        if let Some(Value::Array(rows)) = fields.get_mut("classes") {
            for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                row.remove("reclaimed_bytes");
            }
        }
    }
    report
}

#[derive(Default)]
struct Schedule {
    low: Option<u64>,
    daily: Option<u64>,
    generated: Option<u64>,
    assignments: Option<BTreeSet<String>>,
}

impl Schedule {
    fn due(&mut self, snap: &Snapshot) -> Option<Sweep> {
        if let (Some(old), Some(new)) = (&self.assignments, &snap.assigned)
            && !old.is_subset(new)
        {
            self.generated = None;
        }
        self.assignments.clone_from(&snap.assigned);
        let ready =
            |last: Option<u64>, period| last.is_none_or(|t| snap.now.saturating_sub(t) >= period);
        if snap.free_bytes < low_mark(snap.total_bytes) {
            if ready(self.low, 1800) {
                self.low = Some(snap.now);
                return Some(Sweep::Low);
            }
        } else if snap.free_bytes < sweep_mark(snap.total_bytes) && ready(self.daily, DAY) {
            self.daily = Some(snap.now);
            return Some(Sweep::Daily);
        }
        if ready(self.generated, DAY) {
            self.generated = Some(snap.now);
            return Some(Sweep::Generated);
        }
        None
    }
}

/// Fake provider requests are recorded for assertions and never executed.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Expedite(String),
    WorktreePrune(PathBuf),
    BuilderPrune {
        unused_seconds: u64,
        timeout_seconds: u64,
    },
}

pub struct DiskCleanup {
    area: TempDir,
    seeded: bool,
    evidence: Evidence,
    schedule: Schedule,
    report: Option<Value>,
    fetches: Fetches,
    pub requests: Vec<Request>,
}

impl DiskCleanup {
    pub fn new() -> io::Result<Self> {
        let area = tempfile::tempdir()?;
        fs::File::create_new(area.path().join(".disk-fixture"))?;
        for dir in ["workspace", "tmp", "home"] {
            fs::create_dir(area.path().join(dir))?;
        }
        Ok(Self {
            area,
            seeded: false,
            evidence: Evidence::default(),
            schedule: Schedule::default(),
            report: None,
            fetches: Fetches::default(),
            requests: Vec::new(),
        })
    }

    pub fn root(&self) -> &Path {
        self.area.path()
    }

    pub fn report(&self) -> Option<Value> {
        self.report.clone()
    }

    /// The register a fetch must hold its base clone in while it runs.
    pub fn fetches(&self) -> Fetches {
        self.fetches.clone()
    }

    pub fn woke(&mut self) {
        self.schedule.generated = None;
    }

    pub fn check(&mut self, reading: &Snapshot) -> io::Result<Option<Sweep>> {
        self.check_with_refresh(reading, |_| {})
    }

    /// Deterministic interleaving point for a new hold, assignment or turn
    /// arriving between enumeration and the final filesystem check.
    pub fn check_with_refresh(
        &mut self,
        reading: &Snapshot,
        refresh: impl FnOnce(&mut Snapshot),
    ) -> io::Result<Option<Sweep>> {
        reading.validate()?;
        if !safety::file(&self.root().join(".disk-fixture")) {
            return Err(io::Error::other("missing disposable disk marker"));
        }
        if !self.seeded {
            safety::seed(self.root(), reading)?;
            self.seeded = true;
        }
        self.requests.clear();
        let Some(sweep) = self.schedule.due(reading) else {
            return Ok(None);
        };
        let target = match sweep {
            Sweep::Low => low_mark(reading.total_bytes).saturating_add(5 * GIB),
            Sweep::Daily => sweep_mark(reading.total_bytes),
            Sweep::Generated => u64::MAX,
        };
        let mut observed = reading.clone();
        observed.evidence.clone_from(&self.evidence);
        boundaries::settle_mounts(&mut observed);
        let reading = &observed;
        let mut ledger = Ledger::default();
        let candidates = inventory::plan(
            self.area.path(),
            reading,
            sweep,
            &mut self.requests,
            &mut ledger,
        );
        let mut live = reading.clone();
        refresh(&mut live);
        // Refresh may change holds or assignments. It cannot endorse new
        // file contents on behalf of the original publication check.
        live.files.clone_from(&reading.files);
        live.evidence.clone_from(&reading.evidence);
        boundaries::settle_mounts(&mut live);
        let mut batch = 0;
        let mut maintenance = false;
        for candidate in candidates {
            if reading.free_bytes + ledger.gain >= target {
                break;
            }
            if candidate.kind == Kind::IdleSessionWorktree && !maintenance {
                self.maintain(reading, &live, target, &mut ledger);
                maintenance = true;
                if reading.free_bytes + ledger.gain >= target {
                    break;
                }
            }
            if candidate.kind == Kind::MigratedCache && batch == BATCH {
                self.woke();
                continue;
            }
            match candidate.remove(self.root(), reading, &live, sweep) {
                Ok(bytes) => {
                    self.evidence.reclaimed(&candidate.rel);
                    if candidate.kind == Kind::MigratedCache && bytes > 0 {
                        batch += 1;
                    }
                    ledger.add(reading, candidate.kind, bytes);
                }
                Err(why) => ledger.retain(candidate.kind, why, candidate.bytes),
            }
        }
        if sweep == Sweep::Low && !maintenance {
            self.maintain(reading, &live, target, &mut ledger);
        }
        if sweep == Sweep::Low || !ledger.removed.is_empty() {
            self.report = Some(ledger.readiness(reading));
        }
        Ok(Some(sweep))
    }

    fn maintain(&mut self, reading: &Snapshot, live: &Snapshot, target: u64, tally: &mut Ledger) {
        for (base, bytes) in &live.git_reclaimed {
            if reading.free_bytes + tally.gain >= target {
                return;
            }
            // A clone being fetched is left for the next pass.
            if let Some(_sync) = self.fetches.try_hold(base)
                && inventory::managed(self.root(), base, live)
            {
                self.requests.push(Request::WorktreePrune(base.clone()));
                tally.add(reading, Kind::Git, *bytes);
            }
        }
        if let Some(builder) = &live.builder
            && reading.free_bytes + tally.gain < target
        {
            if !builder.dedicated {
                tally.retain(Kind::DockerBuildCache, "shared_builder", 0);
                return;
            }
            self.requests.push(Request::BuilderPrune {
                unused_seconds: 3600,
                timeout_seconds: 60,
            });
            if builder.elapsed_seconds <= 60 && !safety::other_device(live, "docker") {
                tally.add(reading, Kind::DockerBuildCache, builder.reclaimed_bytes);
            }
        }
    }
}
