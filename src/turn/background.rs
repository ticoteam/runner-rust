//! The fake tool is a sibling of the provider. The runner owns both handles.
//! A provider frame can never designate a host process to keep or terminate.
use super::{afterwatch::Watch, *};
use std::collections::HashMap;
use tokio::{process::Child, sync::oneshot, task::JoinSet};

#[derive(Default)]
struct Running {
    completions: HashMap<String, oneshot::Sender<bool>>,
    tasks: JoinSet<Result<()>>,
}

#[derive(Clone)]
pub(crate) struct Shells {
    pub watch: Watch,
    running: Arc<Mutex<Running>>,
}

pub(super) fn launch() -> Result<Child> {
    Ok(Command::new(std::env::current_exe()?)
        .args(["__synthetic", "background", "wait-for-completion"])
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?)
}

/// Only report a leftover when our child was still running and the
/// operating system has confirmed its termination.
pub(super) async fn stop_unkept(mut child: Child) -> std::io::Result<Option<sweep::Report>> {
    if child.try_wait()?.is_some() {
        return Ok(None);
    }
    child.start_kill()?;
    let status = child.wait().await?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if status.signal() != Some(libc::SIGKILL) {
            return Ok(None);
        }
    }
    #[cfg(not(unix))]
    if status.success() {
        return Ok(None);
    }
    Ok(Some(sweep::Report::stopped_companion()))
}

impl Shells {
    pub(crate) fn new(watch: Watch) -> Self {
        Self {
            watch,
            running: Default::default(),
        }
    }

    pub(super) fn keep(
        &self,
        attempt: &Value,
        thread: &str,
        record: Value,
        until: Instant,
        child: Child,
    ) -> Result<()> {
        let id = attempt["id"]
            .as_str()
            .context("missing attempt")?
            .to_owned();
        let (tx, rx) = oneshot::channel();
        let mut running = self.running.lock().unwrap();
        ensure!(
            !running.completions.contains_key(&id),
            "already watching this turn"
        );
        self.watch.keep(attempt, thread, record, until)?;
        running.completions.insert(id.clone(), tx);
        let watch = self.watch.clone();
        running.tasks.spawn(async move {
            let (exit, output) = finish(child, until, rx).await;
            watch.finished(&id, "fixture-job", exit, &output)
        });
        Ok(())
    }

    pub(super) fn settled(&self, id: &str, accepted: bool) {
        if let Some(tx) = self.running.lock().unwrap().completions.remove(id) {
            let _ = tx.send(accepted);
        }
    }

    pub(crate) fn running(&self) -> bool {
        !self.running.lock().unwrap().tasks.is_empty()
    }

    pub(crate) fn reap(&self) -> Result<()> {
        let mut state = self.running.lock().unwrap();
        while let Some(result) = state.tasks.try_join_next() {
            result??;
        }
        Ok(())
    }
}

async fn finish(
    mut child: Child,
    until: Instant,
    mut ready: oneshot::Receiver<bool>,
) -> (i32, String) {
    let mut input = child.stdin.take();
    let mut released = false;
    let code = loop {
        tokio::select! {
            biased;
            _ = sleep_until(until) => break -9,
            accepted = &mut ready, if !released => {
                if !matches!(accepted, Ok(true)) {break -9;}
                if let Some(mut writer)=input.take() {
                    let _=writer.write_all(b"done\n").await;
                }
                released=true;
            }
            result=child.wait()=> break result.ok().and_then(|s|s.code()).unwrap_or(-1),
        }
    };
    if code < 0 {
        let _ = child.kill().await;
        return (code, String::new());
    }
    // Only this fixed child writes here, at most one short line.
    let mut text = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        use tokio::io::AsyncReadExt;
        let _ = pipe.read_to_string(&mut text).await;
    }
    (code, text)
}
