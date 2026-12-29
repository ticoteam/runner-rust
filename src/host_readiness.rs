//! Host fields for synthetic heartbeats. Each supervisor owns its own cache.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, sync::OnceLock};
use uuid::Uuid;

mod checkout;
pub use checkout::{MIGRATION_SUBJECT, Migration, migrate, publish};
mod instructions;
pub use instructions::{AGENT_ENTRIES, BODY_BYTES, FILE_BYTES, MAIL_BYTES, MAIL_ENTRIES};

fn fingerprint(text: &str) -> Option<String> {
    let id = Uuid::parse_str(text.trim()).ok()?;
    if matches!(id.as_u128(), 0 | u128::MAX) {
        return None;
    }
    let digest = Sha256::new()
        .chain_update(b"tico:device-id:v1\0")
        .chain_update(id.as_bytes())
        .finalize();
    Some(format!("{digest:x}"))
}

/// Accept fixture contents only. Neither field is a path or a command.
fn synthetic_device(fixture: &Value) -> Option<String> {
    if fixture["kind"] == "docker" {
        return None;
    }
    if let Some(raw) = fixture["machine_id"].as_str() {
        return fingerprint(raw);
    }
    for line in fixture["ioreg"].as_str()?.lines() {
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "\"IOPlatformUUID\""
            && let Some(quoted) = value
                .trim()
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
            && let Some(hash) = fingerprint(quoted)
        {
            return Some(hash);
        }
    }
    None
}

/// Inputs for one heartbeat's checkout facts. `features` is None when the hub
/// did not answer this time, which keeps the last answer.
pub struct Context<'a> {
    pub store: &'a Path,
    pub assignments: &'a Value,
    pub integrations: &'a Value,
    pub features: Option<&'a Value>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// A changed instruction file did not fit in this heartbeat.
    pub more: bool,
    /// Bots left out of the mail map, named once per owner.
    pub mail_omitted: Vec<String>,
}

#[derive(Default)]
pub struct HostReadiness {
    device: OnceLock<Option<String>>,
    takes_trust: bool,
    instructions: instructions::Ledger,
    #[cfg(unix)]
    sizes: sessions::Cache,
}

impl HostReadiness {
    /// Called on each full heartbeat with the validated private store root.
    /// Collect a previous result without waiting for disk I/O on the supervisor.
    pub fn update(&mut self, store: &Path, integrations: &Value, body: &mut Value) {
        if body["kind"] != "docker"
            && let Some(hash) = self
                .device
                .get_or_init(|| synthetic_device(&integrations["synthetic_device"]))
        {
            body["device_id"] = Value::String(hash.clone());
        }
        #[cfg(unix)]
        if let Some(report) = self.sizes.refresh(store) {
            body["readiness"]["session_worktrees"] = report.clone();
        }
        #[cfg(not(unix))]
        let _ = store;
    }

    /// Add trust, checkout revisions and instruction files. Call this after
    /// every other body field is set, because the files get the space left over.
    pub async fn report(
        &mut self,
        context: Context<'_>,
        body: &mut Value,
    ) -> anyhow::Result<Outcome> {
        if let Some(features) = context.features {
            self.takes_trust = features["readiness_trust"] == true;
        }
        // Isolation is a stronger claim with its own field.
        if self.takes_trust
            && context.integrations["synthetic_machine"]["trust_group"] == true
            && body["readiness"]["isolated"] != true
        {
            body["readiness"]["trust"] = Value::from("cloud_machine");
        }
        let places = checkout::places(context.store, context.assignments)?;
        checkout::revisions(&places, body).await;
        let (more, mail_omitted) = self.instructions.fill(places, body).await?;
        Ok(Outcome { more, mail_omitted })
    }

    /// Pass the instruction map from the body the hub accepted, after any
    /// size retries. A failed heartbeat acknowledges nothing.
    pub fn acknowledge(&mut self, sent: &Value) {
        self.instructions.acknowledge(sent);
    }
}

#[cfg(unix)]
mod sessions {
    use chrono::{SecondsFormat, Utc};
    use serde_json::{Map, Value, json};
    use std::{
        collections::HashSet,
        fs::{self, Metadata},
        io,
        os::unix::fs::MetadataExt,
        path::Path,
        time::Duration,
    };
    use tokio::{task::JoinSet, time::Instant};

    const INTERVAL: Duration = Duration::from_secs(30 * 60);
    const MAX_BOTS: usize = 200;

    #[derive(Default)]
    pub(super) struct Cache {
        scan: JoinSet<io::Result<Value>>,
        due: Option<Instant>,
        last: Option<Value>,
    }

    impl Cache {
        pub(super) fn refresh(&mut self, store: &Path) -> Option<&Value> {
            if let Some(Ok(Ok(complete))) = self.scan.try_join_next() {
                self.last = Some(complete);
            }
            let now = Instant::now();
            if self.scan.is_empty() && self.due.is_none_or(|deadline| now >= deadline) {
                let root = store.to_owned();
                self.due = Some(now + INTERVAL);
                self.scan.spawn_blocking(move || {
                    let rows = inventory(&root)?;
                    Ok(report(rows))
                });
            }
            self.last.as_ref()
        }
    }

    // Deletions during a scan are normal. All other errors invalidate the scan.
    fn existing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            other => other.map(Some),
        }
    }

    fn children(dir: &Path) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
        Ok(existing(dir.read_dir())?.into_iter().flatten())
    }

    fn directory(path: &Path) -> io::Result<Option<Metadata>> {
        Ok(existing(path.symlink_metadata())?.filter(Metadata::is_dir))
    }

    fn bot_id(path: &Path) -> Option<&str> {
        let id = path.file_name()?.to_str()?.strip_prefix("bot-")?;
        (id.len() <= 100
            && id.as_bytes().first()?.is_ascii_alphanumeric()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
        .then_some(id)
    }

    struct Usage {
        bot: String,
        count: u64,
        bytes: u64,
    }

    fn inventory(store: &Path) -> io::Result<Vec<Usage>> {
        if directory(store)?.is_none() {
            return Ok(Vec::new());
        }
        let mut root = crate::state::temporary(store).map_err(|_| io::ErrorKind::InvalidInput)?;
        for name in ["jobs", "workspace"] {
            root.push(name);
            if directory(&root)?.is_none() {
                return Ok(Vec::new());
            }
        }
        root.push("sessions");
        let Some(base) = directory(&root)? else {
            return Ok(Vec::new());
        };
        let mut rows = Vec::new();
        for entry in children(&root)? {
            let folder = entry?.path();
            let Some(bot) = bot_id(&folder) else {
                continue;
            };
            if directory(&folder)?.is_some_and(|meta| meta.dev() == base.dev())
                && let Some(row) = measure(&folder, bot, base.dev())?
            {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn measure(folder: &Path, bot: &str, volume: u64) -> io::Result<Option<Usage>> {
        let mut pending = vec![folder.to_owned()];
        let mut links = HashSet::new();
        let mut count = 0;
        let mut bytes = 0u64;
        while let Some(parent) = pending.pop() {
            for child in children(&parent)? {
                let path = child?.path();
                let Some(meta) = existing(path.symlink_metadata())? else {
                    continue;
                };
                if meta.dev() != volume {
                    continue;
                }
                if meta.is_dir() {
                    if parent == folder {
                        count += 1;
                    }
                    pending.push(path);
                } else if parent == folder || (meta.nlink() > 1 && !links.insert(meta.ino())) {
                    continue;
                }
                bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
            }
        }
        Ok((count > 0).then(|| Usage {
            bot: bot.to_owned(),
            count,
            bytes,
        }))
    }

    fn report(mut rows: Vec<Usage>) -> Value {
        rows.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.bot.cmp(&b.bot)));
        let bots: Map<_, _> = rows
            .into_iter()
            .take(MAX_BOTS)
            .map(|r| (r.bot, json!({"count":r.count, "bytes":r.bytes})))
            .collect();
        let at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        json!({"at":at, "bots":bots})
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn largest_two_hundred_break_ties_by_bot() {
            let rows = (0..202)
                .rev()
                .map(|i| Usage {
                    bot: format!("bot{i:03}"),
                    count: 1,
                    bytes: if i == 201 { 512 } else { 0 },
                })
                .collect();
            let result = report(rows);
            let bots = result["bots"].as_object().unwrap();
            assert_eq!(bots.len(), 200);
            assert!(bots.contains_key("bot201"));
            assert!(bots.contains_key("bot198"));
            assert!(!bots.contains_key("bot199"));
            assert!(!bots.contains_key("bot200"));
        }

        #[tokio::test(start_paused = true)]
        async fn pending_and_failed_scans_preserve_the_last_complete_report() {
            let root = tempfile::tempdir().unwrap();
            let whole = json!({"at":"2026-01-01T00:00:00+00:00","bots":{}});
            let mut cache = Cache {
                last: Some(whole.clone()),
                due: Some(Instant::now() + INTERVAL),
                ..Cache::default()
            };
            let (release, wait) = tokio::sync::oneshot::channel();
            let task = cache.scan.spawn(async move {
                wait.await.unwrap();
                Err(io::ErrorKind::PermissionDenied.into())
            });
            tokio::time::advance(INTERVAL).await;
            assert_eq!(cache.refresh(root.path()), Some(&whole));
            assert_eq!(cache.scan.len(), 1);
            release.send(()).unwrap();
            while !task.is_finished() {
                tokio::task::yield_now().await;
            }
            assert_eq!(cache.refresh(root.path()), Some(&whole));
            assert_eq!(cache.scan.len(), 1);
            let next = cache.due.unwrap();
            assert_eq!(next, Instant::now() + INTERVAL);
            let result = cache.scan.join_next().await.unwrap().unwrap().unwrap();
            assert_eq!(result["bots"], json!({}));
            tokio::time::advance(INTERVAL - Duration::from_secs(1)).await;
            assert_eq!(cache.refresh(root.path()), Some(&whole));
            assert!(cache.scan.is_empty());
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_eq!(cache.refresh(root.path()), Some(&whole));
            assert_eq!(cache.scan.len(), 1);
            cache.scan.join_next().await.unwrap().unwrap().unwrap();
        }
    }
}
