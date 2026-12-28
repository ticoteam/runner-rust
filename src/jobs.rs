//! Local-only compute jobs and Git fixtures for the synthetic hub.
mod burst;
mod process;
mod repositories;
mod side;
mod side_compat;
mod storage;
mod worktrees;

pub use repositories::{address, folder, github_origin};
pub use side::{SideJobs, backoff};
pub use side_compat::{PendingClose, SideState};
pub use worktrees::safe_path;
pub(crate) use worktrees::{Checkout, Checkouts};

use anyhow::{Result, bail, ensure};
use process::{Group, Tail, drain, log};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use storage::{directory, inside, key, lock, read, remove, save};
use tokio::{sync::Notify, time::Instant};

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub fn assignment_key(what: &str, id: &str, assigned_at: &str) -> String {
    let hash = digest(&format!("{what} {id} {assigned_at}"));
    uuid::Uuid::parse_str(&hash[..32]).unwrap().to_string()
}

fn validate_assignment(at: Option<&str>) -> Result<()> {
    ensure!(
        at.is_none_or(|s| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control)),
        "invalid assignment"
    );
    Ok(())
}

#[derive(Deserialize)]
struct Job {
    id: String,
    assigned_at: Option<String>,
    command: String,
    repo: Option<String>,
    revision: Option<String>,
    files_base64: Option<String>,
    restartable: Option<bool>,
    docker: Option<bool>,
    hours: Option<f64>,
    memory_gb: Option<f64>,
    disk_gb: Option<f64>,
    stop: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    assigned_at: Option<String>,
    end: Option<Value>,
    restartable: bool,
    #[serde(default)]
    docker: bool,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    assigned_at: Option<String>,
    #[serde(default)]
    stop: bool,
}

impl Listed {
    fn matches(&self, assignment: Option<&str>) -> bool {
        self.assigned_at.is_none() || self.assigned_at.as_deref() == assignment
    }
}

struct Activity {
    assignment: Option<String>,
    started: AtomicBool,
    stop: Notify,
    last_seen: Mutex<Instant>,
    log: Tail,
    blocks_restart: bool,
    docker: bool,
    quota: Option<u64>,
    cutoff: Mutex<Option<&'static str>>,
}

#[derive(Default)]
struct Registry {
    closing: bool,
    active: BTreeMap<String, Arc<Activity>>,
    listed: Option<BTreeMap<String, Listed>>,
    reporting: BTreeMap<String, String>,
    probes: Probes,
}

impl Registry {
    fn stopped(&self, job: &Job) -> Result<bool> {
        let mut stopped = job.stop == Some(true);
        if let Some(list) = &self.listed {
            let row = list
                .get(&job.id)
                .ok_or_else(|| anyhow::anyhow!("job withdrawn"))?;
            ensure!(row.matches(job.assigned_at.as_deref()), "stale assignment");
            stopped |= row.stop;
        }
        Ok(stopped)
    }
}

/// Explicit simulated resource readings. Never probe a live Docker daemon,
/// configure a cgroup or use the developer machine's available disk space.
#[derive(Default, Clone, Copy)]
pub struct Probes {
    pub work_bytes: Option<u64>,
    pub docker_bytes: Option<u64>,
    pub residue: usize,
}

#[derive(Clone)]
pub struct Jobs {
    root: PathBuf,
    registry: Arc<Mutex<Registry>>,
}

struct Registration<'a>(&'a Jobs, &'a str);

/// Keep an assignment visible while the transport retries its final report.
/// The file lock also keeps reconciliation from collecting its receipt.
pub struct Reporting {
    jobs: Jobs,
    id: String,
    _guard: storage::ResourceLock,
}

impl Drop for Reporting {
    fn drop(&mut self) {
        self.jobs
            .registry
            .lock()
            .unwrap()
            .reporting
            .remove(&self.id);
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.0.registry.lock().unwrap().active.remove(self.1);
    }
}

impl Jobs {
    pub fn new(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let temp = std::env::temp_dir().canonicalize()?;
        ensure!(
            root != temp && root.starts_with(temp),
            "jobs need private temporary state"
        );
        Ok(Self {
            root: directory(&root, "jobs")?,
            registry: Arc::default(),
        })
    }

    pub fn probes(&self, readings: Probes) {
        self.registry.lock().unwrap().probes = readings;
    }

    pub fn busy(&self) -> bool {
        let state = self.registry.lock().unwrap();
        !state.active.is_empty() || !state.reporting.is_empty()
    }

    pub fn closing(&self) -> bool {
        self.registry.lock().unwrap().closing
    }

    pub fn close(&self, closing: bool) -> bool {
        let mut state = self.registry.lock().unwrap();
        state.closing = closing;
        state.active.values().any(|a| a.blocks_restart)
    }

    pub fn holds_restart(&self) -> bool {
        self.registry
            .lock()
            .unwrap()
            .active
            .values()
            .any(|a| a.blocks_restart)
    }

    pub fn stop(&self, id: &str) -> bool {
        self.request_stop(id, None)
    }

    pub fn stop_assignment(&self, id: &str, assigned_at: &str) -> bool {
        self.request_stop(id, Some(assigned_at))
    }

    fn request_stop(&self, id: &str, assignment: Option<&str>) -> bool {
        let state = self.registry.lock().unwrap();
        let Some(job) = state.active.get(id) else {
            return false;
        };
        if assignment.is_some_and(|at| at != job.assignment.as_deref().unwrap_or_default()) {
            return false;
        }
        job.stop.notify_one();
        true
    }

    pub fn renew(&self, id: &str, assigned_at: &str) -> bool {
        let state = self.registry.lock().unwrap();
        let Some(job) = state.active.get(id) else {
            return false;
        };
        if job.assignment.as_deref().unwrap_or_default() != assigned_at {
            return false;
        }
        *job.last_seen.lock().unwrap() = Instant::now();
        true
    }

    pub fn progress(&self) -> Vec<Value> {
        let state = self.registry.lock().unwrap();
        state
            .active
            .iter()
            .filter(|(_, task)| task.started.load(Ordering::Acquire))
            .map(|(id, task)| {
                let mut row = json!({"id": id, "state":"running", "log":log(&task.log)});
                if let Some(at) = &task.assignment {
                    row["assigned_at"] = json!(at);
                }
                row
            })
            .collect()
    }

    pub fn report(&self) -> Value {
        let state = self.registry.lock().unwrap();
        let p = state.probes;
        let held: BTreeMap<_, _> = state
            .active
            .iter()
            .filter_map(|(id, a)| Some((id, a.assignment.as_ref()?)))
            .chain(state.reporting.iter().filter(|(_, at)| !at.is_empty()))
            .collect();
        let running: Vec<_> = held
            .into_iter()
            .take(64)
            .map(|(id, at)| json!({"id":id,"assigned_at":at}))
            .collect();
        json!({
            "readiness":{"compute":{
                "plain":p.work_bytes.is_some(),
                "why":if p.work_bytes.is_some() {""} else {"synthetic limits not supplied"},
                "work_bytes":p.work_bytes,
                "docker":p.docker_bytes.is_some() && p.residue == 0,
                "docker_bytes":p.docker_bytes, "residue":p.residue,"closing":state.closing
            }},
            "compute_running":running
        })
    }

    /// A single victim for each pressure incident, based on simulated measurements.
    pub fn pressure(&self, total: u64, free: u64, usage: &BTreeMap<String, u64>) -> Option<String> {
        if free >= 8 << 30 && free >= (total / 100) * 8 {
            return None;
        }
        let state = self.registry.lock().unwrap();
        if state
            .active
            .values()
            .any(|a| a.cutoff.lock().unwrap().is_some())
        {
            return None;
        }
        let (excess, _, _, id) = state
            .active
            .iter()
            .map(|(id, a)| {
                let bytes = usage.get(id).copied().unwrap_or_default();
                let excess = bytes.saturating_sub(a.quota.unwrap_or(u64::MAX));
                (excess, a.docker, bytes, id)
            })
            .max()?;
        let victim = &state.active[id];
        *victim.cutoff.lock().unwrap() = Some(if excess > 0 {
            "disk_quota"
        } else {
            "host_disk_pressure"
        });
        victim.stop.notify_one();
        Some(id.to_owned())
    }

    fn record(&self, id: &str) -> Result<PathBuf> {
        inside(
            &directory(&self.root, "records")?,
            &format!("{}.json", key(id)?),
        )
    }

    fn folder(&self, id: &str) -> Result<PathBuf> {
        inside(&directory(&self.root, "compute")?, key(id)?)
    }

    pub fn reporting(&self, id: &str, assigned_at: &str) -> Result<Reporting> {
        let guard = lock(&self.root, &format!("job:{id}"))?;
        let record =
            read::<Record>(&self.record(id)?)?.ok_or_else(|| anyhow::anyhow!("no receipt"))?;
        ensure!(
            record.assigned_at.as_deref().unwrap_or_default() == assigned_at
                && record.end.is_some(),
            "missing or stale receipt"
        );
        let mut state = self.registry.lock().unwrap();
        state
            .reporting
            .insert(id.to_owned(), assigned_at.to_owned());
        Ok(Reporting {
            jobs: self.clone(),
            id: id.to_owned(),
            _guard: guard,
        })
    }

    /// A definitive GET refusal can retire only the assignment requested.
    pub fn forget(&self, id: &str, assigned_at: &str) -> Result<()> {
        let _guard = lock(&self.root, &format!("job:{id}"))?;
        let path = self.record(id)?;
        if let Some(record) = read::<Record>(&path)? {
            ensure!(
                record.assigned_at.as_deref().unwrap_or_default() == assigned_at,
                "stale refusal"
            );
        }
        remove(&self.folder(id)?)?;
        remove(&path)
    }

    pub fn acknowledge(&self, id: &str, assigned_at: &str) -> Result<()> {
        let _guard = lock(&self.root, &format!("job:{id}"))?;
        let path = self.record(id)?;
        let Some(record) = read::<Record>(&path)? else {
            return Ok(());
        };
        ensure!(
            record.assigned_at.as_deref().unwrap_or_default() == assigned_at,
            "stale acknowledgment"
        );
        let body = record
            .end
            .ok_or_else(|| anyhow::anyhow!("assignment unfinished"))?;
        if !record.restartable || body["failure_kind"] != "runner_restart" {
            remove(&self.folder(id)?)?;
        }
        remove(&path)
    }

    /// Call only with a complete, successful heartbeat listing. A partial
    /// or malformed response must never authorize pruning.
    pub fn reconcile(&self, listed: &Value) -> Result<()> {
        let mut wanted = BTreeMap::new();
        for row in serde_json::from_value::<Vec<Listed>>(listed.clone())? {
            validate_assignment(row.assigned_at.as_deref())?;
            let id = key(&row.id)?.to_owned();
            ensure!(wanted.insert(id, row).is_none(), "duplicate job id");
        }
        {
            let mut state = self.registry.lock().unwrap();
            for (id, activity) in &state.active {
                let keep = wanted
                    .get(id.as_str())
                    .is_some_and(|row| !row.stop && row.matches(activity.assignment.as_deref()));
                if !keep {
                    activity.stop.notify_one();
                }
            }
            state.listed = Some(wanted);
        }
        let mut obsolete = BTreeSet::new();
        for name in ["compute", "records"] {
            for entry in fs::read_dir(directory(&self.root, name)?)? {
                let Ok(file) = entry?.file_name().into_string() else {
                    continue;
                };
                let id = if name == "records" {
                    file.strip_suffix(".json").unwrap_or("")
                } else {
                    &file
                };
                if key(id).is_ok() {
                    obsolete.insert(id.to_owned());
                }
            }
        }
        for id in obsolete {
            if let Ok(_guard) = lock(&self.root, &format!("job:{id}")) {
                let state = self.registry.lock().unwrap();
                if state
                    .listed
                    .as_ref()
                    .is_some_and(|list| list.contains_key(&id))
                {
                    continue;
                }
                drop(state);
                remove(&self.folder(&id)?)?;
                remove(&self.record(&id)?)?;
            }
        }
        Ok(())
    }

    /// The caller uploads the receipt and acknowledges it only once the
    /// hub accepts it. A replay before that point returns the saved body.
    pub async fn run(&self, input: &Value) -> Result<Value> {
        self.run_with_start(input, || async { Ok(false) }).await
    }

    /// The start callback returns true if the hub has stopped this assignment.
    /// A transport error leaves no intent, so the same start can be retried.
    pub async fn run_with_start<F, Fut>(&self, input: &Value, start: F) -> Result<Value>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<bool>>,
    {
        let job: Job = serde_json::from_value(input.clone())?;
        let id = key(&job.id)?;
        validate_assignment(job.assigned_at.as_deref())?;
        let _guard = lock(&self.root, &format!("job:{id}"))?;
        let path = self.record(id)?;
        let existing = read::<Record>(&path)?;
        let stopped = self.registry.lock().unwrap().stopped(&job)?;
        let restartable = job.restartable == Some(true);
        let mut replace_folder = false;
        if let Some(prior) = existing {
            ensure!(
                job.assigned_at.is_some() || prior.assigned_at.is_none(),
                "legacy request cannot replace an assignment"
            );
            if job.assigned_at.is_some() && prior.assigned_at == job.assigned_at {
                if let Some(end) = prior.end {
                    ensure!(
                        end["assigned_at"].as_str() == job.assigned_at.as_deref()
                            && matches!(end["state"].as_str(), Some("done" | "failed" | "stopped")),
                        "invalid saved receipt"
                    );
                    return Ok(end);
                }
                if prior.restartable && prior.docker {
                    let p = self.registry.lock().unwrap().probes;
                    ensure!(
                        p.docker_bytes.is_some() && p.residue == 0,
                        "Docker cleanup pending"
                    );
                }
                let end = receipt(
                    &job,
                    "failed",
                    None,
                    "Its computer's runner restarted",
                    Some("runner_restart"),
                    "",
                    "",
                );
                save(
                    &path,
                    &Record {
                        end: Some(end.clone()),
                        ..prior
                    },
                )?;
                return Ok(end);
            }
            replace_folder = job.assigned_at.is_some()
                && (prior.assigned_at.is_none()
                    || !prior.restartable
                    || prior
                        .end
                        .as_ref()
                        .is_some_and(|v| v["failure_kind"] != "runner_restart"));
        }
        let task = Arc::new(Activity {
            assignment: job.assigned_at.clone(),
            started: AtomicBool::new(false),
            stop: Notify::new(),
            last_seen: Mutex::new(Instant::now()),
            log: Tail::default(),
            blocks_restart: job.assigned_at.is_some() && !restartable && !stopped,
            docker: job.docker == Some(true),
            quota: job.disk_gb.map(|n| (n * ((1u64 << 30) as f64)) as u64),
            cutoff: Mutex::default(),
        });
        {
            let mut state = self.registry.lock().unwrap();
            // A complete list may have changed while the record was read.
            ensure!(state.stopped(&job)? == stopped, "assignment changed");
            ensure!(!state.closing || !task.blocks_restart, "runner is closing");
            if task.docker && !stopped && job.assigned_at.is_some() {
                ensure!(
                    state.probes.docker_bytes.is_some() && state.probes.residue == 0,
                    "Docker unavailable"
                );
                ensure!(!state.active.values().any(|a| a.docker), "Docker occupied");
            }
            ensure!(!state.active.contains_key(id), "already running");
            state.active.insert(id.to_owned(), task.clone());
        }
        let _registration = Registration(self, id);
        let folder = self.folder(id)?;
        if replace_folder {
            remove(&folder)?;
        }
        if job.assigned_at.is_none() {
            // Legacy jobs can run again in the same folder. An interrupted
            // attempt must not expose an end left by an earlier invocation.
            remove(&path)?;
        }
        let mut record = Record {
            assigned_at: job.assigned_at.clone(),
            restartable,
            end: None,
            docker: task.docker,
        };
        let stopped_end = || receipt(&job, "stopped", None, "Stopped", None, "", "");
        let result = if stopped {
            Ok(stopped_end())
        } else {
            let prepared = tokio::select! {
                biased;
                _ = task.stop.notified() => Ok(true),
                result = self.prepare(&job, &folder) => result.map(|()| false),
            };
            match prepared {
                Err(error) => Err(error),
                Ok(true) => Ok(stopped_end()),
                Ok(false) => {
                    let refused = tokio::select! {
                        biased;
                        _ = task.stop.notified() => true,
                        reply = start() => reply?,
                    };
                    if refused {
                        Ok(stopped_end())
                    } else {
                        if job.assigned_at.is_some() {
                            save(&path, &record)?;
                        }
                        *task.last_seen.lock().unwrap() = Instant::now();
                        task.started.store(true, Ordering::Release);
                        self.execute(&job, &folder, &task).await
                    }
                }
            }
        };
        let end = match result {
            Ok(value) => value,
            Err(error) if error.is::<LeaseLost>() => return Err(error),
            Err(error) => receipt(
                &job,
                "failed",
                None,
                &error.to_string(),
                None,
                &log(&task.log),
                "",
            ),
        };
        record.end = Some(end.clone());
        save(&path, &record)?;
        Ok(end)
    }

    async fn prepare(&self, job: &Job, folder: &Path) -> Result<()> {
        fs::create_dir_all(folder)?;
        let work = inside(folder, "work")?;
        if !work.is_dir() {
            let stage = tempfile::tempdir_in(folder)?;
            match (&job.repo, &job.revision) {
                (Some(repo), Some(revision)) => self.checkout(repo, revision, stage.path()).await?,
                (None, None) => {}
                _ => bail!("repository and revision must be supplied together"),
            }
            storage::unpack(
                stage.path(),
                job.files_base64.as_deref().unwrap_or_default(),
            )?;
            fs::rename(stage.path(), &work)?;
        }
        directory(folder, "out")?;
        directory(folder, "tmp")?;
        Ok(())
    }

    async fn execute(&self, job: &Job, folder: &Path, task: &Activity) -> Result<Value> {
        let work = inside(folder, "work")?;
        let out = inside(folder, "out")?;
        let duration = Duration::try_from_secs_f64(job.hours.unwrap_or(1.) * 3600.)?;
        ensure!(
            duration <= Duration::from_secs(31_536_000),
            "invalid time limit"
        );
        // A synthetic job has a fixed simulated one-MiB working set.
        ensure!(
            job.memory_gb.unwrap_or(1.) >= 1. / 1024.,
            "memory limit exceeded"
        );
        let command = if let Some(output) = job.command.strip_prefix("output ") {
            let (name, text) = output
                .split_once(' ')
                .ok_or_else(|| anyhow::anyhow!("expected file and text"))?;
            ensure!(text.len() <= 10_000_000, "output too large");
            let file = inside(&out, name)?;
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, text)?;
            "true"
        } else {
            &job.command
        };
        let mut child = Group::spawn(process::fake(&work, command, &job.id, task.docker)?)?;
        let mut readers = tokio::task::JoinSet::new();
        readers.spawn(drain(child.child.stdout.take().unwrap(), task.log.clone()));
        readers.spawn(drain(child.child.stderr.take().unwrap(), task.log.clone()));
        let deadline = Instant::now() + duration;
        let mut awake = SystemTime::now();
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        let (state, code, reason, kind) = loop {
            tokio::select! {
                biased;
                _ = task.stop.notified() => {
                    let cause = *task.cutoff.lock().unwrap();
                    if cause.is_some() {
                        break ("failed", None, "Its computer ran short of disk space".into(), cause);
                    }
                    break ("stopped", None, "Stopped".into(), None);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    break ("failed", None, format!("It reached its limit of {} hours", job.hours.unwrap_or(1.)), None);
                }
                _ = tick.tick() => {
                    let limit = Duration::from_secs(25 * 60);
                    if task.last_seen.lock().unwrap().elapsed() >= limit || awake.elapsed().is_ok_and(|d| d >= limit) {
                        child.halt(Duration::from_secs(2)).await;
                        return Err(LeaseLost.into());
                    }
                    awake = SystemTime::now();
                }
                status = child.child.wait() => {
                    let status = status?;
                    if status.success() {
                        break ("done", Some(0), String::new(), None);
                    }
                    let mut reason = format!("Exit code {}", status.code().unwrap_or(-1));
                    #[cfg(unix)]
                    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
                        reason = format!("Ended by signal {signal}");
                    }
                    break ("failed", status.code(), reason, None);
                }
            }
        };
        if child.child.id().is_some() {
            child.halt(Duration::from_secs(2)).await;
        }
        drop(child);
        while let Some(done) = readers.join_next().await {
            done??;
        }
        Ok(receipt(
            job,
            state,
            code,
            &reason,
            kind,
            &log(&task.log),
            &storage::pack(&out)?,
        ))
    }
}

#[derive(Debug)]
pub struct LeaseLost;

impl std::fmt::Display for LeaseLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("compute lease lost")
    }
}
impl std::error::Error for LeaseLost {}

fn receipt(
    job: &Job,
    state: &str,
    code: Option<i32>,
    reason: &str,
    kind: Option<&str>,
    log: &str,
    output: &str,
) -> Value {
    let mut row = json!({
        "state":state,"exit_code":code,"reason":reason.chars().take(300).collect::<String>(),
        "log":log, "output_base64":output
    });
    if let Some(at) = &job.assigned_at {
        row["assigned_at"] = json!(at);
        if let Some(kind) = kind {
            row["failure_kind"] = json!(kind);
        }
    }
    row
}
