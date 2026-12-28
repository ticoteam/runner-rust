//! Synthetic plan relay. Only configured subscriptions and closed simulation
//! markers participate. A successful rotation proposes a revision change,
//! which takes effect only when the loopback hub confirms it.
use super::{Accounts, Entry, Login, epoch, label};
use crate::{
    hub::{Hub, Refusal},
    state,
};
use anyhow::{Result, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

const ROUTE: &str = "runner-claude-logins";
const PAGE: usize = 50;
const LIMIT: usize = 4;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Claude,
    Codex,
}

impl Provider {
    fn key(self, id: &str) -> Login {
        let runtime = match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        };
        Login::new(runtime, &format!("subscription:{id}"))
    }
}

// A late reply cannot update a replacement plan with the same public name.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stamp {
    owner: Uuid,
    generation: u64,
    revision: u64,
}

impl Stamp {
    fn of(entry: &Entry) -> Self {
        Self {
            owner: entry.state.id,
            generation: entry.state.generation,
            revision: entry.state.revision,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    synthetic: bool,
    subscription: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Rotation {
    Rotated,
    Unchanged,
    SignedOut,
    Failed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Refresh {
    synthetic: bool,
    provider: Provider,
    subscription: String,
    lease: String,
    revision: u64,
    fixture: Rotation,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Prepared,
    Succeeded,
    Rejected,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    plan: Login,
    stamp: Stamp,
    lease: String,
    state: Outcome,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reading {
    Recorded,
    Limited,
    Failed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    synthetic: bool,
    subscription: String,
    provider: Provider,
    id: String,
    fixture: Reading,
    retry_after: Option<u64>,
    #[serde(default)]
    models: bool,
    #[serde(default)]
    display_names: bool,
    #[serde(default)]
    scoped_model: bool,
}

impl Usage {
    fn read(&self, entry: &Entry) -> Value {
        match self.fixture {
            Reading::Failed => return json!({"state":"failed"}),
            Reading::Limited => return json!({"state":"limited","retry_after":self.retry_after}),
            Reading::Recorded => {}
        }
        let now = Utc::now().timestamp();
        let read = |name: &str| {
            let row = entry.state.windows.get(name)?;
            let used = row["used_percent"].as_f64()?;
            let reset = epoch(&row["resets_at"])?;
            (reset > now && reset <= now + 8 * 86400)
                .then(|| json!({"used_percent":used,"resets_at":row["resets_at"]}))
        };
        let Some(week) = read("weekly") else {
            return json!({"state":"failed"});
        };
        let mut body = json!({"state":"succeeded","seven_day":week,"five_hour":read("five_hour")});
        let catalog = entry.models.as_ref().filter(|_| self.models);
        match self.provider {
            Provider::Claude => {
                let model = read("model_weekly").map(|mut row| {
                    row["model"] = json!("Synthetic");
                    row
                });
                if self.scoped_model {
                    body["scoped_model"] = json!(model.as_ref().map(|v| &v["model"]));
                }
                body["models"] = json!(model.into_iter().collect::<Vec<_>>());
                body["reset_credits"] = Value::Null;
                if let Some(rows) = catalog.filter(|rows| !rows.is_empty()) {
                    body["claude_models"] = json!(rows);
                }
            }
            Provider::Codex => {
                if let Some(rows) = catalog {
                    let mut rows = rows.clone();
                    if !self.display_names {
                        for row in &mut rows {
                            if let Some(fields) = row.as_object_mut() {
                                fields.remove("display_name");
                            }
                        }
                    }
                    body["codex_models"] = json!(rows);
                }
            }
        }
        body
    }
}

pub struct Logins {
    accounts: Accounts,
    journal: PathBuf,
    remembered: BTreeMap<String, Instant>,
    stale: BTreeSet<Stamp>,
    retry: Option<Instant>,
}

impl Logins {
    pub fn new(root: &Path, accounts: Accounts) -> Result<Self> {
        let journal = state::temporary(root)?.join("synthetic-claude-logins");
        ensure!(!journal.is_symlink(), "invalid login journal");
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&journal)?;
        Ok(Self {
            accounts,
            journal,
            remembered: BTreeMap::new(),
            stale: BTreeSet::new(),
            retry: None,
        })
    }

    fn live(&mut self) -> Result<Vec<(Login, Stamp)>> {
        let plans = self.accounts.access(false, |registry| {
            Ok(registry
                .entries
                .iter()
                .filter(|(key, entry)| {
                    matches!(key.runtime.as_str(), "claude" | "codex")
                        && entry.configured_active.is_some()
                        && entry.state.active
                        && entry.busy > 0
                })
                .map(|(key, entry)| (key.clone(), Stamp::of(entry)))
                .collect::<Vec<_>>())
        })?;
        self.stale.retain(|s| plans.iter().any(|(_, p)| s == p));
        Ok(plans)
    }

    fn change(&mut self, page: &[(Login, Stamp)], reply: &Value) -> Result<()> {
        let Some(rows) = reply["tokens"].as_array() else {
            return Ok(());
        };
        let mut changes = BTreeMap::new();
        for row in rows {
            if row.is_object()
                && let Ok(item) = Change::deserialize(row)
                && item.synthetic
                && label(&item.subscription)
                && item.revision > 0
            {
                changes.insert(item.subscription, item.revision);
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.accounts.access(true, |registry| {
            for (key, stamp) in page {
                let Some(next) = changes.get(&key.binding["subscription:".len()..]) else {
                    continue;
                };
                if let Some(entry) = registry.entries.get_mut(key)
                    && entry.state.active
                    && Stamp::of(entry) == *stamp
                    && *next >= stamp.revision
                {
                    self.stale.remove(stamp);
                    entry.state.revision = *next;
                }
            }
            Ok(())
        })
    }

    fn stage(&mut self, index: usize, job: Refresh) -> Result<()> {
        if !job.synthetic
            || !label(&job.lease)
            || !label(&job.subscription)
            || self.remembered.contains_key(&job.lease)
        {
            return Ok(());
        }
        let plan = job.provider.key(&job.subscription);
        let Some(stamp) = self.accounts.access(false, |registry| {
            Ok(registry
                .entries
                .get(&plan)
                .filter(|e| e.state.active && e.state.revision == job.revision)
                .map(Stamp::of))
        })?
        else {
            return Ok(());
        };
        let path = self
            .journal
            .join(format!("{index}-{}.json", Uuid::new_v4()));
        let mut record = Record {
            plan,
            stamp,
            lease: job.lease,
            state: Outcome::Prepared,
        };
        state::write(&path, &record)?;
        self.remembered.insert(record.lease.clone(), Instant::now());
        // One atomic replacement. A crash before it leaves only Prepared,
        // which is reported as a failed attempt without repeating the job.
        record.state = match job.fixture {
            Rotation::Rotated => Outcome::Succeeded,
            Rotation::SignedOut => Outcome::Rejected,
            Rotation::Unchanged | Rotation::Failed => Outcome::Failed,
        };
        state::write(&path, &record)
    }

    async fn flush(&mut self, hub: &Hub) -> Result<bool> {
        ensure!(!self.journal.is_symlink(), "invalid login journal");
        let mut answered = false;
        // The current pass starts only after all older results have drained.
        // Sort by the original job's position, including after a restart.
        let mut paths = fs::read_dir(&self.journal)?
            .map(|item| item.map(|file| file.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort_unstable();
        for path in paths {
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Ok(record) = state::read::<Record>(&path) else {
                continue;
            };
            let Some(id) = record.plan.binding.strip_prefix("subscription:") else {
                continue;
            };
            if !label(id)
                || !label(&record.lease)
                || !matches!(record.plan.runtime.as_str(), "claude" | "codex")
                || !self.accounts.access(false, |registry| {
                    Ok(registry
                        .entries
                        .get(&record.plan)
                        .is_some_and(|e| e.state.id == record.stamp.owner))
                })?
            {
                continue;
            }
            let outcome = match record.state {
                Outcome::Prepared => Outcome::Failed,
                state => state,
            };
            let body = json!({"synthetic":true,"lease":record.lease,
                "revision":record.stamp.revision,"state":outcome});
            let route = format!("{ROUTE}/{id}/refreshed");
            let key = format!("plan:{id}:{}", record.lease);
            let reply = match hub.post(&route, &body, &key).await {
                Ok(reply) => reply,
                Err(err) if terminal(&err) => Value::Null,
                Err(_) => anyhow::bail!("synthetic refresh delivery failed"),
            };
            if matches!(outcome, Outcome::Succeeded) {
                let stamp = record.stamp;
                self.accounts.access(true, |registry| {
                    if let Some(entry) = registry.entries.get_mut(&record.plan)
                        && entry.state.active
                        && Stamp::of(entry) == stamp
                    {
                        if reply["stored"] == true
                            && let Some(next) = reply["revision"].as_u64()
                            && next > stamp.revision
                        {
                            entry.state.revision = next;
                        } else {
                            self.stale.insert(stamp);
                        }
                    }
                    Ok(())
                })?;
            }
            self.remembered.insert(record.lease, Instant::now());
            fs::remove_file(path)?;
            answered = true;
        }
        Ok(answered)
    }

    async fn usage(&mut self, hub: &Hub, job: Usage) -> Result<()> {
        if !job.synthetic
            || !label(&job.id)
            || !label(&job.subscription)
            || self.remembered.contains_key(&job.id)
        {
            return Ok(());
        }
        let key = job.provider.key(&job.subscription);
        let Some(mut body) = self.accounts.access(false, |registry| {
            Ok(registry
                .entries
                .get(&key)
                .filter(|entry| entry.state.active)
                .map(|entry| job.read(entry)))
        })?
        else {
            return Ok(());
        };
        let route = format!("{ROUTE}/{}/usage", job.subscription);
        body["id"] = json!(job.id);
        self.remembered.insert(job.id, Instant::now());
        if let Err(err) = hub.post(&route, &body, "").await
            && !terminal(&err)
        {
            anyhow::bail!("synthetic usage delivery failed");
        }
        Ok(())
    }

    pub async fn poll(&mut self, hub: &Hub, ask: bool, wake: impl FnOnce()) -> Result<()> {
        let answered = self.flush(hub).await?;
        if !(ask || answered) || self.retry.is_some_and(|at| at > Instant::now()) {
            return Ok(());
        }
        let plans = self.live()?;
        let mut first = None;
        let mut failed = false;
        let mut wake = Some(wake);
        for offset in (0..plans.len().max(1)).step_by(PAGE) {
            let page = &plans[offset..(offset + PAGE).min(plans.len())];
            let live: Vec<_> = page
                .iter()
                .map(|(key, stamp)| {
                    let revision = if self.stale.contains(stamp) {
                        0
                    } else {
                        stamp.revision
                    };
                    json!({"subscription":&key.binding["subscription:".len()..],"revision":revision})
                })
                .collect();
            match hub.post(ROUTE, &json!({"live":live}), "").await {
                Ok(reply) => {
                    self.change(page, &reply)?;
                    if first.is_none() {
                        self.retry = None;
                        if reply["inbox_rewrites"] == true
                            && let Some(trigger) = wake.take()
                        {
                            trigger();
                        }
                        first = Some(reply);
                    }
                }
                Err(err) => {
                    if first.is_none()
                        && err
                            .downcast_ref::<Refusal>()
                            .is_some_and(|r| matches!(r.status, 404 | 405 | 422))
                    {
                        self.retry = Some(Instant::now() + Duration::from_secs(600));
                        return Ok(());
                    }
                    failed = true;
                    break;
                }
            }
        }
        if let Some(reply) = first {
            self.remembered
                .retain(|_, when| when.elapsed() < Duration::from_secs(1800));
            for (index, row) in reply["refreshes"]
                .as_array()
                .into_iter()
                .flatten()
                .take(LIMIT)
                .enumerate()
            {
                if row.is_object()
                    && let Ok(job) = Refresh::deserialize(row)
                {
                    self.stage(index, job)?;
                }
            }
            self.flush(hub).await?;
            for row in reply["usage"].as_array().into_iter().flatten().take(LIMIT) {
                if row.is_object()
                    && let Ok(job) = Usage::deserialize(row)
                {
                    self.usage(hub, job).await?;
                }
            }
        }
        ensure!(!failed, "synthetic login poll failed");
        Ok(())
    }
}

fn terminal(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Refusal>().is_some_and(|r| !r.retry())
}
