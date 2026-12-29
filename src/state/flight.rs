//! Per-fixture turn clocks and optional local recorder. The state lock owner
//! owns the writer. No thread or open turn survives a normal supervisor exit.
use super::{Store, segment};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::JoinHandle,
};
use tokio::time::Instant;

mod writer;

pub const MARKS: &[&str] = &[
    "claimed",
    "prepared",
    "refreshed",
    "placed",
    "harness_started",
    "skills_ready",
    "acknowledged",
    "claude_spawned",
    "harness_spawned",
    "claude_init",
    "first_output",
    "first_text",
    "first_delta_posted",
    "claude_result",
    "model_done",
    "scrubbed",
    "finished",
    "saved",
    "flushed",
    "complete_posted",
    "done",
];

fn known(name: &str) -> bool {
    MARKS.contains(&name) || matches!(name, "fetch_skipped" | "fetched_first" | "start_asked")
}

// Use the same per-kind schema at both boundaries. In particular a partial,
// copied file must not allow the JSON command to expose arbitrary event data.
pub fn project(kind: &str, mut row: Value) -> Option<Value> {
    let fields = row.as_object_mut()?;
    let (numbers, flags, labels): (&[&str], &[&str], &[&str]) = match kind {
        "runner.start" => (&["pid"], &[], &["version", "build"]),
        "runner.process" => (
            &[
                "turns",
                "dropped",
                "rss_bytes",
                "cpu_user_ms",
                "cpu_system_ms",
                "children_cpu_ms",
            ],
            &[],
            &[],
        ),
        "runner.turn" => (
            &["total_ms", "heard_ms", "model_calls", "transcript_bytes"],
            &["settled", "warm"],
            &["attempt", "bot", "runtime", "outcome"],
        ),
        "runner.heartbeat" => (&["tries", "ms", "status"], &["ok"], &["code"]),
        "runner.git" => (&["ms"], &[], &["verb", "repo"]),
        "runner.cleanup" => (&[], &["ok"], &["phase"]),
        "compute.deferred" => (&["status"], &[], &[]),
        _ => return None,
    };
    fields.retain(|field, value| {
        let name = field.as_str();
        match (kind, name) {
            (_, "v") => value.is_u64(),
            ("runner.git", "code") => value.is_i64() || value.is_null(),
            ("runner.git", "fault") => matches!(value.as_str(), Some("timeout" | "io" | "stopped")),
            ("runner.turn", "phases") => {
                let Some(marks) = value.as_object_mut() else {
                    return false;
                };
                marks.retain(|name, time| known(name) && time.is_u64());
                true
            }
            _ => {
                (numbers.contains(&name) && value.is_u64())
                    || (flags.contains(&name) && value.is_boolean())
                    || (labels.contains(&name)
                        && value.as_str().is_some_and(|s| segment(s).is_ok()))
            }
        }
    });
    fields.insert("kind".into(), json!(kind));
    Some(row)
}

fn now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0
}

fn envelope(kind: &str, fields: Value) -> Option<Value> {
    let mut row = project(kind, fields)?;
    row["ts"] = json!(now());
    row["v"] = json!(1);
    Some(row)
}

#[derive(Default)]
struct Book {
    send_timings: bool,
    heard: Option<Instant>,
    turns: BTreeMap<String, Clock>,
}

struct Clock {
    started: Instant,
    claimed_at: f64,
    heard_ms: Option<u64>,
    phases: Map<String, Value>,
    facts: Map<String, Value>,
    outcome: Option<String>,
    runtime: Option<String>,
}

impl Clock {
    fn elapsed(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    fn record(&mut self, phase: &str) {
        let ms = self.elapsed();
        if phase == "claude_result" || !self.phases.contains_key(phase) {
            self.phases.insert(phase.to_owned(), json!(ms));
        }
    }
}

#[derive(Default)]
struct State {
    book: Mutex<Book>,
    dropped: AtomicU64,
}

struct Recorder {
    tx: Option<SyncSender<Value>>,
    state: Arc<State>,
}

static ACTIVE: Mutex<BTreeMap<PathBuf, Arc<Recorder>>> = Mutex::new(BTreeMap::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn active(store: &Store) -> Option<Arc<Recorder>> {
    lock(&ACTIVE).get(&store.0).cloned()
}

#[must_use]
pub struct Recording {
    directory: Option<PathBuf>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some(dir) = &self.directory {
            lock(&ACTIVE).remove(dir);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn start(store: &Store) -> Recording {
    launch(
        store,
        std::env::var_os("TICO_FLIGHT_RECORDER").is_none_or(|s| s != "0"),
    )
}

fn launch(store: &Store, enabled: bool) -> Recording {
    let mut recording = Recording {
        directory: None,
        worker: None,
    };
    if store.0.is_symlink() || super::temporary(&store.0).is_err() {
        return recording;
    }
    let mut registry = lock(&ACTIVE);
    if registry.contains_key(&store.0) {
        return recording;
    }
    let state = Arc::new(State::default());
    let tx = if enabled {
        let (tx, rx) = sync_channel(4096);
        let directory = store.0.clone();
        let counters = state.clone();
        recording.worker = std::thread::Builder::new()
            .name("flight".into())
            .spawn(move || writer::run(directory, rx, counters))
            .ok();
        recording.worker.is_some().then_some(tx)
    } else {
        None
    };
    recording.directory = Some(store.0.clone());
    registry.insert(store.0.clone(), Arc::new(Recorder { tx, state }));
    drop(registry);
    emit(
        store,
        "runner.start",
        json!({
            "pid":std::process::id(), "version":"0.5.4",
            "build":option_env!("BUILD_REVISION").unwrap_or("development"),
        }),
    );
    recording
}

pub(super) fn emit(store: &Store, kind: &str, row: Value) {
    let ms = row["ms"].as_u64().unwrap_or_default();
    if (kind == "runner.heartbeat" && row["ok"] != false && ms < 1000)
        || (kind == "runner.git"
            && ms < 2000
            && !matches!(row["fault"].as_str(), Some("io" | "timeout")))
    {
        return;
    }
    if let Some(recorder) = active(store)
        && let Some(tx) = &recorder.tx
        && let Some(row) = envelope(kind, row)
        && tx.try_send(row).is_err()
    {
        recorder.state.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn git(work: &Path, args: &[&str], ms: u64, code: Option<i32>, fault: Option<&str>) {
    if ms < 2000 && !matches!(fault, Some("timeout" | "io")) {
        return;
    }
    let Some(root) = lock(&ACTIVE)
        .keys()
        .rev()
        .find(|root| work.starts_with(root))
        .cloned()
    else {
        return;
    };
    let mut options = args.iter().copied();
    let mut folder = work;
    while let Some(word) = options.next() {
        match word {
            "-C" => {
                if let Some(path) = options.next() {
                    folder = Path::new(path)
                }
            }
            "-c" | "--git-dir" | "--work-tree" => {
                options.next();
            }
            flag if flag.starts_with('-') => continue,
            verb => {
                emit(
                    &Store(root),
                    "runner.git",
                    json!({
                        "verb":verb,"repo":folder.file_name().and_then(|s| s.to_str()),
                        "ms":ms,"code":code,"fault":fault
                    }),
                );
                break;
            }
        }
    }
}

pub fn set_timings(store: &Store, enabled: bool) {
    if let Some(recorder) = active(store) {
        lock(&recorder.state.book).send_timings = enabled;
    }
}

pub fn mark(store: &Store, id: &str, phase: &str) {
    let Some(recorder) = active(store) else {
        return;
    };
    let mut book = lock(&recorder.state.book);
    if phase == "heard" {
        book.heard = Some(Instant::now());
    } else if id != "-" && phase == "claimed" {
        if book.turns.len() >= 512
            && !book.turns.contains_key(id)
            && let Some((old, _)) = book.turns.iter().min_by_key(|(_, clock)| clock.started)
        {
            let old = old.to_owned();
            book.turns.remove(&old);
        }
        let started = Instant::now();
        let heard_ms = book
            .heard
            .map(|heard| started.duration_since(heard).as_millis() as u64)
            .filter(|&ms| ms < 60_000);
        let clock = Clock {
            started,
            claimed_at: now(),
            heard_ms,
            phases: Map::from_iter([("claimed".into(), json!(0))]),
            facts: Map::new(),
            outcome: None,
            runtime: None,
        };
        book.turns.insert(id.to_owned(), clock);
    } else if known(phase)
        && let Some(clock) = book.turns.get_mut(id)
    {
        clock.record(phase);
    }
}

fn update(store: &Store, id: &str, f: impl FnOnce(&mut Clock)) {
    if let Some(recorder) = active(store)
        && let Some(clock) = lock(&recorder.state.book).turns.get_mut(id)
    {
        f(clock);
    }
}

pub fn fact(store: &Store, id: &str, key: &str, value: Value) {
    update(store, id, |clock| match key {
        "warm" if value.is_boolean() => {
            clock.facts.entry(key).or_insert(value);
        }
        "transcript_bytes" if value.is_u64() => {
            clock.facts.insert(key.into(), value);
        }
        "runtime" => clock.runtime = value.as_str().map(str::to_owned),
        "outcome" => clock.outcome = value.as_str().map(str::to_owned),
        _ => {}
    });
}

pub fn model_calls(store: &Store, id: &str, n: usize) {
    update(store, id, |clock| {
        let count = clock.facts.entry("model_calls").or_insert(json!(0));
        *count = json!(count.as_u64().unwrap_or_default().saturating_add(n as u64));
    });
}

/// Snapshot before saving a completion. Never include the local work-wakeup gap.
pub fn timings(store: &Store, id: &str) -> Option<Value> {
    let recorder = active(store)?;
    let book = lock(&recorder.state.book);
    if !book.send_timings {
        return None;
    }
    let clock = book.turns.get(id)?;
    let mut row = Value::Object(clock.facts.clone());
    row["claimed_at"] = json!(clock.claimed_at);
    row["phases"] = json!(clock.phases);
    Some(row)
}

pub fn end(store: &Store, id: &str, bot: &str, runtime: &str, outcome: &str, settled: bool) {
    let Some(recorder) = active(store) else {
        return;
    };
    let Some(mut clock) = lock(&recorder.state.book).turns.remove(id) else {
        return;
    };
    clock.record("done");
    let mut row = json!({
        "attempt":id,"bot":bot,"runtime":clock.runtime.as_deref().unwrap_or(runtime),
        "outcome":clock.outcome.as_deref().unwrap_or(outcome),"settled":settled,
        "heard_ms":clock.heard_ms,"total_ms":clock.elapsed(),"phases":clock.phases
    });
    if let Some(fields) = row.as_object_mut() {
        fields.extend(clock.facts);
    }
    emit(store, "runner.turn", row);
}
