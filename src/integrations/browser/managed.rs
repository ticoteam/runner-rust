//! A single owner mutates the in-memory windows. Network waits are concurrent
//! across profiles, while each profile waits for its preceding report.
mod window;
pub(in crate::integrations) use window::notebook;

#[cfg(test)]
mod tests;

use super::Integrations;
use crate::hub::{Hub, Refusal, segment};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    task::JoinHandle,
    time::{Instant, sleep, sleep_until},
};
use window::{Command, Windows};

const MAX_REPORTS: usize = 8;
const MAX_PENDING: usize = 32;

#[derive(Default)]
pub(in crate::integrations) struct Managed {
    enabled: bool,
    host: Option<Host>,
}

struct Host {
    open: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Integrations {
    pub(crate) fn managed_browser(&self, fixture: &Value) -> Value {
        let browser = &mut self.0.state.lock().unwrap().managed_browser;
        browser.enabled = fixture == true;
        if !browser.enabled || browser.host.as_ref().is_some_and(|h| h.task.is_finished()) {
            browser.host = None;
        }
        let open = browser
            .host
            .as_ref()
            .map_or(0, |h| h.open.load(Ordering::Relaxed));
        json!({"chrome":browser.enabled,"version":browser.enabled.then_some("synthetic-1"),"open":open})
    }

    pub(crate) fn browser_accepted(&self, names: &Value) {
        let browser = &mut self.0.state.lock().unwrap().managed_browser;
        if !browser.enabled
            || !names
                .as_array()
                .is_some_and(|caps| caps.iter().any(|cap| cap == "browser_v1"))
        {
            browser.host = None;
            return;
        }
        browser.host.get_or_insert_with(|| {
            let open = Arc::new(AtomicUsize::new(0));
            let task = tokio::spawn(serve(self.0.hub.clone(), open.clone()));
            Host { open, task }
        });
    }
}

// Flatten one bounded hub response at a time. Deadlines start on receipt,
// including time spent waiting for room in the local command queue.
async fn batch(hub: Hub) -> Option<(impl Iterator<Item = Command>, Hub)> {
    let mut backoff = 1;
    loop {
        let start = Instant::now();
        let seconds = match hub.browser_commands().await {
            Ok(mut body) => {
                backoff = 1;
                if let Some(Value::Array(rows)) = body.get_mut("commands").map(Value::take)
                    && !rows.is_empty()
                {
                    let now = Instant::now();
                    let commands = rows.into_iter().filter_map(move |row| {
                        let id = segment(row["id"].as_str()?).ok()?;
                        Some(Command::parse(id, &row, now))
                    });
                    return Some((commands, hub));
                }
                if start.elapsed() < Duration::from_secs(2) {
                    5
                } else {
                    0
                }
            }
            Err(e) if e.downcast_ref::<Refusal>().is_some_and(|r| r.status == 404) => 300,
            Err(_) => {
                let delay = backoff;
                backoff = (backoff * 2).min(60);
                delay
            }
        };
        sleep(Duration::from_secs(seconds)).await;
    }
}

async fn report(hub: &Hub, cmd: Command, mut body: Value) -> String {
    // Separate the synthetic attachment from the report before any retries.
    if let Some(file) = body
        .as_object_mut()
        .and_then(|fields| fields.remove("file"))
    {
        let name = file["name"].as_str().expect("fixture download name");
        let bytes = STANDARD
            .decode(file["data"].as_str().expect("fixture download data"))
            .expect("validated fixture download");
        if hub.browser_file(&cmd.id, name, bytes).await.is_err() {
            let mut failure = window::failure("upload_failed");
            failure["url"] = body["url"].take();
            failure["title"] = body["title"].take();
            body = failure;
        }
    }
    let path = format!("runner-browser-commands/{}/report", cmd.id);
    let key = format!("browser-report-{}", cmd.id);
    for attempt in 0..3 {
        match hub.post(&path, &body, &key).await {
            Err(e) if attempt < 2 && e.downcast_ref::<Refusal>().is_some_and(Refusal::retry) => {
                sleep(Duration::from_secs(1 << attempt)).await;
            }
            _ => break,
        }
    }
    cmd.profile
}

async fn serve(hub: Hub, open: Arc<AtomicUsize>) {
    let mut windows = Windows::default();
    let mut pending = VecDeque::<Command>::new();
    let mut busy = BTreeSet::new();
    let mut reports = stream::FuturesUnordered::new();
    let commands = stream::unfold(hub.clone(), batch).flat_map(stream::iter);
    tokio::pin!(commands);
    loop {
        windows.expire();
        while reports.len() < MAX_REPORTS {
            let Some(index) = pending.iter().position(|cmd| !busy.contains(&cmd.profile)) else {
                break;
            };
            let cmd = pending.remove(index).unwrap();
            busy.insert(cmd.profile.clone());
            let body = windows.execute(&cmd);
            reports.push(report(&hub, cmd, body));
        }
        open.store(windows.len(), Ordering::Relaxed);
        tokio::select! {
            Some(cmd) = commands.next(), if pending.len() < MAX_PENDING => pending.push_back(cmd),
            Some(profile) = reports.next(), if !reports.is_empty() => {
                busy.remove(&profile);
            }
            _ = sleep_until(windows.next_expiry()) => {}
        }
    }
}
