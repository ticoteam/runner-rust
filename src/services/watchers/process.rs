//! Fixed cases run in a fresh copy of the development executable. No command
//! from a manifest is ever used as an executable, argument or file path.
use super::{Hub, OUTPUT_LIMIT, Run, WatchSpec, cursor, hash, items, stamp};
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
    task::{AbortHandle, JoinSet},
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

async fn execute(root: &Path, hub: &Hub, bot: &str, spec: &WatchSpec) -> Result<()> {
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
        .stderr(capture.try_clone()?)
        .kill_on_drop(true);
    if allowed {
        command.env("WATCHER_KEY", GRANT);
    }
    #[cfg(unix)]
    command.process_group(0);
    let started = stamp();
    let mut child = command.spawn()?;
    let (exit, timed_out) = match timeout(Duration::from_secs(spec.timeout), child.wait()).await {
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
            #[cfg(unix)]
            if let Some(pid) = child.id() {
                // SAFETY: the unreaped child leads our private process group.
                unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
            }
            let _ = child.start_kill();
            child.wait().await?;
            (-9, true)
        }
    };
    capture.rewind()?;
    let mut bytes = Vec::new();
    capture
        .take((OUTPUT_LIMIT + 21) as u64)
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
    let output =
        String::from_utf8_lossy(&raw[..raw.len().min(OUTPUT_LIMIT)]).replace(GRANT, "[redacted]");
    Run {
        started,
        output,
        timed_out,
        exit,
        previous,
        next,
    }
    .report(hub, &path, bot, spec)
    .await?;
    Ok(())
}

type Key = (String, String);

pub(in crate::services) struct Workers {
    slots: Arc<Semaphore>,
    jobs: JoinSet<Result<()>>,
    active: BTreeMap<Key, AbortHandle>,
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
        if let Some(result) = self.jobs.join_next().await
            && !matches!(result, Ok(Ok(())))
        {
            eprintln!("tico-runner: synthetic watcher stopped before acknowledgment");
        }
    }

    pub(in crate::services) fn tick(
        &mut self,
        root: &Path,
        hub: &Hub,
        programs: BTreeMap<Key, WatchSpec>,
        assigned: bool,
    ) {
        let now = Instant::now();
        // Revoke removed assignments immediately, even between scans.
        self.programs.retain(|key, _| programs.contains_key(key));
        if self.scan.is_none_or(|deadline| now >= deadline) || !assigned {
            self.programs = programs;
            self.scan = assigned.then_some(now + Duration::from_secs(30));
        }
        self.active.retain(|_, job| !job.is_finished());
        self.due
            .retain(|key, _| self.programs.contains_key(key) || self.active.contains_key(key));
        for (key, spec) in &self.programs {
            if self.active.contains_key(key) || self.due.get(key).is_some_and(|at| *at > now) {
                continue;
            }
            self.due
                .insert(key.clone(), now + Duration::from_secs(spec.every));
            let slots = self.slots.clone();
            let hub = hub.clone();
            let root = root.to_owned();
            let bot = key.0.clone();
            let spec = spec.clone();
            let task = self.jobs.spawn(async move {
                let _permit = slots.acquire_owned().await?;
                execute(&root, &hub, &bot, &spec).await
            });
            self.active.insert(key.clone(), task);
        }
    }
}
