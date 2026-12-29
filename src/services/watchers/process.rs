//! Fixed cases run in a fresh copy of the development executable. No command
//! from a manifest is ever used as an executable, argument or file path.
use super::{Hub, OUTPUT_LIMIT, Run, WatchSpec, cursor, hash, items, stamp};
use crate::jobs::Group;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    io::{Read, Seek, Write},
    path::Path,
    process::{ExitCode, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::Command,
    sync::Semaphore,
    task::{Id, JoinError, JoinSet},
    time::{Instant, timeout},
};

const GRANT: &str = "mock-watcher-value";
const CASES: &[&str] = &[
    "fixture/scan",
    "fixture/failure",
    "fixture/slow",
    "fixture/overflow",
];

impl WatchSpec {
    pub(in crate::services) fn fixture(&self) -> bool {
        self.argv.len() == 1 && CASES.contains(&self.argv[0].as_str())
    }
}

/// Private executable entry point. Only the numeric cursor and the presence
/// of a fixed synthetic grant affect output. Never echo arbitrary input.
pub fn watcher_child() -> ExitCode {
    emit().unwrap_or(ExitCode::FAILURE)
}

fn emit() -> Result<ExitCode> {
    let case = env::var("TICO_WATCHER_CASE")?;
    ensure!(CASES.contains(&case.as_str()) && env::var_os("HUB_TOKEN").is_none());
    let cursor = env::var("TICO_CURSOR")?.parse::<u64>()?;
    let next = cursor.checked_add(1).context("cursor exhausted")?;
    let grant = if env::var("WATCHER_KEY").as_deref() == Ok(GRANT) {
        GRANT
    } else {
        "none"
    };
    // The first line is the private cursor proposal, outside the report cap.
    let mut out = std::io::stdout().lock();
    writeln!(out, "{next}")?;
    writeln!(out, "scan {next} grant {grant}")?;
    out.flush()?;
    let event = json!({"op":"task","key":format!("scan:{next}"),"title":grant});
    writeln!(std::io::stderr(), "tico-event {event}")?;
    match case.as_str() {
        "fixture/failure" => return Ok(ExitCode::from(3)),
        "fixture/slow" => std::thread::sleep(Duration::from_secs(4)),
        "fixture/overflow" => {
            for index in 1..=50 {
                let comment = json!({"op":"comment","key":format!("note:{index}")});
                writeln!(out, "tico-event {comment}")?;
            }
            out.write_all(&vec![b'x'; OUTPUT_LIMIT])?;
            writeln!(out, "past the limit")?;
        }
        _ => {}
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

/// The fixture hub can authorize one inert marker. Never forward any other
/// values or let a grant choose a process environment variable.
async fn granted(hub: &Hub, bot: &str) -> Result<bool> {
    let mut reply = hub
        .request("runner-watcher-credentials", None)?
        .query(&[("bot", bot)])
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?;
    let mut data = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        ensure!(data.len() + chunk.len() <= 64 * 1024);
        data.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&data)?;
    Ok(items(&value["credentials"]).iter().any(|entry| {
        entry["kind"] == "env" && entry["env"] == "WATCHER_KEY" && entry["value"] == GRANT
    }))
}

async fn execute(
    slots: &Semaphore,
    root: &Path,
    hub: &Hub,
    bot: &str,
    spec: &WatchSpec,
) -> Result<Option<String>> {
    let _permit = slots.acquire().await?;
    ensure!(spec.fixture());
    let id = hash(format!("{bot}/{}", spec.name));
    let path = root.join(format!("watch-worker-{id}.json"));
    let previous = cursor(&path)?;
    let number = if previous.is_null() {
        0
    } else {
        previous.as_u64().context("invalid watcher cursor")?
    };
    let allowed = granted(hub, bot).await?;
    let folder = tempfile::tempdir_in(root)?;
    // Cloned handles share an offset. The fixed child writes a bounded
    // amount even in the overflow case and cannot block on a full pipe.
    let mut capture = tempfile::tempfile_in(folder.path())?;
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("__watcher")
        .current_dir(folder.path())
        .env_clear()
        .env("TICO_WATCHER_CASE", &spec.argv[0])
        .env("TICO_WATCHER", &spec.name)
        .env("TICO_CURSOR", number.to_string())
        .env("HUB_BOT", bot)
        .env("HUB_EMPLOYEE", bot)
        .stdin(Stdio::null())
        .stdout(capture.try_clone()?)
        .stderr(capture.try_clone()?);
    if allowed {
        command.env("WATCHER_KEY", GRANT);
    }
    let started = stamp();
    let mut group = Group::spawn(command)?;
    let finished = timeout(
        Duration::from_secs(spec.timeout),
        group.wait_and_stop_descendants(),
    )
    .await;
    let (exit, timed_out) = match finished {
        Ok(status) => {
            let status = status?;
            #[cfg(unix)]
            let code = {
                use std::os::unix::process::ExitStatusExt;
                status
                    .code()
                    .or_else(|| status.signal().map(|signal| -signal))
            };
            #[cfg(not(unix))]
            let code = status.code();
            (i64::from(code.unwrap_or(-1)).clamp(-255, 255), false)
        }
        Err(_) => {
            group.kill().await?;
            (-9, true)
        }
    };
    capture.rewind()?;
    let mut bytes = Vec::new();
    capture
        .take((OUTPUT_LIMIT + 21 + 6 * GRANT.len()) as u64)
        .read_to_end(&mut bytes)?;
    let (next, raw) = match bytes.iter().position(|&byte| byte == b'\n') {
        Some(n) => {
            let n_cursor = std::str::from_utf8(&bytes[..n])?.parse::<u64>()?;
            ensure!(Some(n_cursor) == number.checked_add(1));
            (json!(n_cursor), &bytes[n + 1..])
        }
        None if timed_out => (Value::Null, &[][..]),
        None => anyhow::bail!("missing cursor proposal"),
    };
    let output = crate::redaction::mask_fixture(raw, [GRANT], OUTPUT_LIMIT);
    let report = Run {
        started,
        output,
        timed_out,
        exit,
        previous,
        next,
    }
    .report(hub, &path, bot, spec)
    .await?;
    // Only use the accepted, redacted log. A refusal takes precedence over
    // the child's status, and a timeout takes precedence over its signal.
    Ok(if timed_out {
        Some("timed out".into())
    } else if exit != 0 {
        let log = report["output"].as_str().unwrap_or_default();
        let tail = log
            .chars()
            .skip(log.chars().count().saturating_sub(300))
            .collect::<String>();
        Some(format!("exited {exit}: {tail}"))
    } else {
        None
    })
}

type Key = (String, String);
type Completion = (Key, Result<Option<String>>);

// Error chains may carry URLs, local paths or response data. Keep only
// the phase and numeric status for diagnostics and duplicate detection.
fn failure(error: &anyhow::Error) -> String {
    if let Some(refusal) = error.downcast_ref::<crate::hub::Refusal>() {
        format!("report not accepted ({})", refusal.status)
    } else if let Some(request) = error.downcast_ref::<reqwest::Error>() {
        let status = request.status().map_or(0, |s| s.as_u16());
        format!("grant request failed ({status})")
    } else {
        "could not complete run".into()
    }
}

pub(in crate::services) struct Workers {
    slots: Arc<Semaphore>,
    jobs: JoinSet<Completion>,
    active: BTreeMap<Key, Id>,
    problems: BTreeMap<Key, String>,
    programs: BTreeMap<Key, WatchSpec>,
    due: BTreeMap<Key, Instant>,
    scan: Option<Instant>,
}

impl Default for Workers {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(3)),
            jobs: JoinSet::new(),
            active: BTreeMap::new(),
            problems: BTreeMap::new(),
            programs: BTreeMap::new(),
            due: BTreeMap::new(),
            scan: None,
        }
    }
}

impl Workers {
    pub(in crate::services) fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    pub(in crate::services) fn cancel(&mut self) {
        self.jobs.abort_all();
    }

    pub(in crate::services) async fn finish_one(&mut self) {
        if let Some(result) = self.jobs.join_next().await {
            self.finish(result);
        }
    }

    fn finish(&mut self, result: Result<Completion, JoinError>) {
        let (key, problem) = match result {
            Ok((key, Ok(problem))) => (key, problem),
            Ok((key, Err(error))) => (key, Some(failure(&error))),
            Err(error) => {
                let Some((key, _)) = self.active.iter().find(|(_, id)| **id == error.id()) else {
                    return;
                };
                let key = key.clone();
                if error.is_cancelled() {
                    self.active.remove(&key);
                    return;
                }
                (key, Some("worker stopped unexpectedly".into()))
            }
        };
        self.active.remove(&key);
        if let Some(problem) = self.changed_problem(&key, problem) {
            eprintln!("tico-runner: watcher {}/{} {problem}", key.0, key.1);
        }
    }

    fn changed_problem(&mut self, key: &Key, problem: Option<String>) -> Option<String> {
        let Some(problem) = problem else {
            self.problems.remove(key);
            return None;
        };
        if self.problems.get(key) == Some(&problem) {
            return None;
        }
        self.problems.insert(key.clone(), problem.clone());
        Some(problem)
    }

    pub(in crate::services) fn tick(
        &mut self,
        root: &Path,
        hub: &Hub,
        programs: BTreeMap<Key, WatchSpec>,
        assigned: bool,
    ) {
        // A heartbeat can win the select against completion. Record the
        // previous outcome before admitting another run of the same key.
        while let Some(result) = self.jobs.try_join_next() {
            self.finish(result);
        }
        let now = Instant::now();
        // Revoke removed assignments immediately, even between scans.
        self.programs.retain(|key, _| programs.contains_key(key));
        if self.scan.is_none_or(|deadline| now >= deadline) || !assigned {
            self.programs = programs;
            self.scan = assigned.then_some(now + Duration::from_secs(30));
        }
        // A temporary removal must not let a returning watcher bypass its
        // interval. Expired deadlines no longer affect any future decision.
        self.due.retain(|_, at| *at > now);
        self.problems.retain(|key, _| {
            self.programs.contains_key(key)
                || self.active.contains_key(key)
                || self.due.contains_key(key)
        });
        for (key, spec) in &self.programs {
            if self.active.contains_key(key) || self.due.contains_key(key) {
                continue;
            }
            self.due
                .insert(key.clone(), now + Duration::from_secs(spec.every));
            let slots = self.slots.clone();
            let hub = hub.clone();
            let root = root.to_owned();
            let run_key = key.clone();
            let spec = spec.clone();
            let task = self.jobs.spawn(async move {
                let outcome = execute(&slots, &root, &hub, &run_key.0, &spec).await;
                (run_key, outcome)
            });
            self.active.insert(key.clone(), task.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn queued_run_survives_missed_intervals_without_catchup() -> Result<()> {
        let mut workers = Workers::default();
        let slots = workers.slots.clone().acquire_many_owned(3).await?;
        let root = tempfile::tempdir()?;
        // Invalid local state ends the worker just after slot acquisition,
        // before it can fetch a grant or start a process.
        let id = hash("ops/scan");
        std::fs::write(root.path().join(format!("watch-worker-{id}.json")), "{}")?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let key = ("ops".to_string(), "scan".to_string());
        let spec = WatchSpec {
            name: key.1.clone(),
            argv: vec!["fixture/scan".into()],
            every: 60,
            timeout: 1,
        };
        let tick = |workers: &mut Workers| {
            let programs = BTreeMap::from([(key.clone(), spec.clone())]);
            workers.tick(root.path(), &hub, programs, true);
        };
        tick(&mut workers);
        let first = workers.active[&key];
        for seconds in [30, 30, 120] {
            advance(Duration::from_secs(seconds)).await;
            tick(&mut workers);
            assert_eq!(workers.active[&key], first);
            assert_eq!(workers.jobs.len(), 1);
        }
        drop(slots);
        workers.finish_one().await;
        assert!(!workers.busy());
        assert!(workers.problems.contains_key(&key));

        // The overdue run starts immediately. Repeated ticks at this same
        // instant cannot enqueue one worker for each missed interval.
        tick(&mut workers);
        tick(&mut workers);
        assert_eq!(workers.jobs.len(), 1);
        workers.finish_one().await;
        tick(&mut workers);
        assert!(!workers.busy());

        // An empty assignment followed by an immediate return cannot
        // reset the deadline set by the overdue run.
        workers.tick(root.path(), &hub, BTreeMap::new(), false);
        tick(&mut workers);
        assert!(!workers.busy());
        advance(Duration::from_secs(59)).await;
        tick(&mut workers);
        assert!(!workers.busy());
        advance(Duration::from_secs(1)).await;
        tick(&mut workers);
        assert_eq!(workers.jobs.len(), 1);
        workers.finish_one().await;
        Ok(())
    }

    #[test]
    fn diagnostics_are_per_watcher_until_recovery_or_change() {
        let mut workers = Workers::default();
        let first = ("ops".into(), "scan".into());
        let other = ("dev".into(), "scan".into());
        let late = || Some("timed out".to_string());
        assert!(workers.changed_problem(&first, late()).is_some());
        assert!(workers.changed_problem(&first, late()).is_none());
        assert!(workers.changed_problem(&other, late()).is_some());
        let refused = Some("report not accepted (503)".into());
        assert!(workers.changed_problem(&first, refused).is_some());
        assert!(workers.changed_problem(&first, late()).is_some());
        assert!(workers.changed_problem(&first, None).is_none());
        assert!(workers.changed_problem(&first, late()).is_some());
        assert!(workers.changed_problem(&other, late()).is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watcher_group_kills_detached_grandchild_on_drop_and_timeout() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

        for kill_explicitly in [false, true] {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", "sleep 30 & echo ready; exec sleep 30"])
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut group = Group::spawn(cmd)?;
            let stdout = group.child.stdout.take().context("missing stdout")?;
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            timeout(Duration::from_secs(3), reader.read_line(&mut line)).await??;
            assert_eq!(line.trim(), "ready");
            if kill_explicitly {
                timeout(Duration::from_secs(3), group.kill()).await??;
            } else {
                drop(group);
            }
            let mut rest = Vec::new();
            let n = timeout(Duration::from_secs(3), reader.read_to_end(&mut rest)).await??;
            assert_eq!(n, 0, "detached grandchild kept stdout open");
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn watcher_group_kills_detached_grandchild_after_leader_exit() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & echo ready; exit 0"])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut group = Group::spawn(cmd)?;
        let stdout = group.child.stdout.take().context("missing stdout")?;
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        timeout(Duration::from_secs(3), reader.read_line(&mut line)).await??;
        assert_eq!(line.trim(), "ready");
        let status = timeout(Duration::from_secs(3), group.wait_and_stop_descendants()).await??;
        assert!(status.success());
        let mut rest = Vec::new();
        let n = timeout(Duration::from_secs(3), reader.read_to_end(&mut rest)).await??;
        assert_eq!(n, 0, "detached grandchild survived leader exit");
        Ok(())
    }
}
