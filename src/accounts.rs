//! Synthetic account metadata and admission. No provider homes, environment
//! or key material enter this module. A revision invalidates
//! late observations from every lease that used the previous sign-in.
use crate::state::Config;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use uuid::Uuid;

pub mod antigravity;
pub mod claude;
mod discovery;
mod fallback;
mod readiness;
mod storage;
mod subscriptions;
use subscriptions::{Grant, Pending, Projection, RefreshPoll};

const RUNTIMES: [&str; 4] = ["codex", "claude", "antigravity", "pi"];

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    login_revisions: BTreeMap<String, BTreeMap<String, u64>>,
    bot_profiles: BTreeMap<String, String>,
    sources: BTreeMap<String, Sources>,
    subscriptions: Vec<Subscription>,
    disabled: BTreeSet<String>,
    signed_out: BTreeSet<String>,
    bot_keys: BTreeMap<String, BTreeSet<String>>,
    probes: readiness::Probes,
    claude_models: BTreeMap<String, discovery::Fixture>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Sources {
    computer: bool,
    terminal: bool,
    shared: bool,
    key_off: bool,
    login: bool,
}

impl Sources {
    fn source(&self) -> Option<&'static str> {
        if !self.key_off {
            for (name, present) in [
                ("computer", self.computer),
                ("terminal", self.terminal),
                ("shared", self.shared),
            ] {
                if present {
                    return Some(name);
                }
            }
        }
        self.login.then_some("login")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    id: String,
    runtime: String,
    revision: u64,
    #[serde(default)]
    active: bool,
    capacity: Option<usize>,
    antigravity_slot: Option<antigravity::Slot>,
}

#[derive(Clone, Ord, PartialOrd, Eq, PartialEq, Serialize, Deserialize)]
struct Login {
    runtime: String,
    binding: String,
}

impl Login {
    fn new(runtime: &str, binding: &str) -> Self {
        Self {
            runtime: runtime.into(),
            binding: binding.into(),
        }
    }
}

#[derive(Default)]
struct Entry {
    source: Option<&'static str>,
    antigravity_slot: Option<antigravity::Slot>,
    configured_active: Option<bool>,
    capacity: Option<usize>,
    busy: usize,
    account: Option<Value>,
    models: Option<Vec<Value>>,
    claude_version: Option<Value>,
    state: LoginState,
    pending: Option<Pending>,
}

// Discovery responses stay local. The fingerprint detects a change of
// synthetic identity without putting the account's email on disk.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginState {
    id: Uuid,
    identity: Option<[u8; 32]>,
    generation: u64,
    revision: u64,
    active: bool,
    refused_until: i64,
    limited_until: i64,
    windows: BTreeMap<String, Value>,
    #[serde(default)]
    projections: BTreeMap<String, Projection>,
    usage: [u64; 5],
}

impl Default for LoginState {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            identity: None,
            generation: 0,
            revision: 0,
            active: true,
            refused_until: 0,
            limited_until: 0,
            windows: BTreeMap::new(),
            projections: BTreeMap::new(),
            usage: [0; 5],
        }
    }
}

impl Entry {
    fn status(&self, now: i64) -> &'static str {
        if self.source.is_none() || !self.state.active {
            "missing"
        } else if self.state.refused_until > now {
            "rejected"
        } else {
            "ready"
        }
    }

    fn row(&self, now: i64) -> Value {
        let mut row = json!({"installed":true,"authenticated":self.status(now)});
        if let Some(fields) = &self.claude_version {
            row["version"] = fields["version"].clone();
            row["models"] = fields["models"].clone();
        }
        if self.status(now) == "ready" {
            if let Some(account) = &self.account {
                row["account"] = account.clone();
            }
            if let Some(models) = &self.models {
                row["listed_models"] = json!(models);
            }
            for (field, window) in &self.state.windows {
                if epoch(&window["resets_at"]).is_none_or(|t| t > now) {
                    row[field] = window.clone();
                }
            }
        }
        if self.state.limited_until > now {
            row["limited_until"] = json!(self.state.limited_until);
        }
        if let Some(source @ ("computer" | "shared" | "terminal")) = self.source {
            row["key_source"] = json!(source);
        }
        row
    }

    fn observe(&mut self, runtime: &str, event: &Value, now: i64) {
        let state = &mut self.state;
        state
            .windows
            .retain(|_, row| epoch(&row["resets_at"]).is_none_or(|t| t > now));
        match event["kind"].as_str() {
            Some("tokens") => {
                for (sum, key) in state.usage.iter_mut().zip([
                    "input",
                    "cached",
                    "cache_write",
                    "cache_write_1h",
                    "output",
                ]) {
                    *sum = sum.saturating_add(event["usage"][key].as_u64().unwrap_or_default());
                }
            }
            Some("turn_failed")
                if event["auth_rejected"] == true || event["code"] == "api_error_401"
                // Codex carries a textual authentication marker without a
                // separate flag on the wire. Only classify terminal failures.
                || (runtime == "codex" && event["error"].as_str().is_some_and(|reason|
                    !reason.to_ascii_lowercase().contains("since logged out or signed in to another account")
                    && crate::providers::failure(reason)["auth_rejected"] == true)) =>
            {
                state.refused_until = now.saturating_add(300);
            }
            Some("turn_failed") if event["limit"] == true => {
                let reset = epoch(&event["resets_at"]).filter(|t| *t > now);
                let window = state
                    .windows
                    .iter()
                    .filter(|(k, v)| {
                        k.as_str() != "model_weekly"
                            && (v["used_percent"].as_f64() == Some(100.0)
                                || v["status"] == "rejected")
                    })
                    .filter_map(|(_, v)| epoch(&v["resets_at"]))
                    .filter(|t| *t > now && *t <= now.saturating_add(8 * 86400))
                    .max();
                state.limited_until = if event["capacity"] == true {
                    now.saturating_add(120)
                } else {
                    reset.or(window).unwrap_or(now.saturating_add(1800))
                };
            }
            Some("turn_completed") if event["status"] == "completed" => {
                state.refused_until = 0;
                state.limited_until = 0;
            }
            _ => {}
        }
    }
}

fn window(event: &Value, subscription: Option<&str>, now: i64) -> Option<Value> {
    let percent = &event["used_percent"];
    if !percent.is_null() && !percent.as_f64().is_some_and(|p| (0.0..=100.0).contains(&p)) {
        return None;
    }
    let reset = &event["resets_at"];
    if !reset.is_null() && epoch(reset).is_none_or(|t| t <= now) {
        return None;
    }
    let mut row = json!({"used_percent":percent,"resets_at":reset,"origin":"login",
        "subscription_id":null,"status":null});
    if let Some(id) = subscription {
        row["origin"] = json!("subscription");
        row["subscription_id"] = json!(id);
    }
    if let Some(status @ ("rejected" | "allowed" | "allowed_warning")) = event["status"].as_str() {
        row["status"] = json!(status);
    }
    Some(row)
}

fn epoch(value: &Value) -> Option<i64> {
    DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|d| d.timestamp())
}

fn plan_name(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| {
        matches!(
            *s,
            "free" | "go" | "plus" | "pro" | "team" | "enterprise" | "business" | "max" | "edu"
        )
    })
}

fn label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

struct Registry {
    default: String,
    profiles: BTreeMap<String, String>,
    assignments: BTreeMap<String, String>,
    probes: readiness::Probes,
    discovery: discovery::Catalog,
    entries: BTreeMap<Login, Entry>,
}

#[derive(Clone)]
pub struct Accounts {
    registry: Arc<Mutex<Registry>>,
    storage: Option<Arc<storage::Store>>,
    poll: Arc<tokio::sync::Mutex<RefreshPoll>>,
}

#[derive(Debug)]
pub(crate) struct LoginLimited;

impl std::fmt::Display for LoginLimited {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("usage limit reached")
    }
}

impl std::error::Error for LoginLimited {}

pub struct Lease {
    pub(crate) claude_version: Option<String>,
    pub profile: String,
    pub source: String,
    pub subscription: Option<String>,
    pub(crate) antigravity_slot: Option<antigravity::Slot>,
    login: Login,
    id: Uuid,
    revision: u64,
    attempt: Option<String>,
    synthetic_refresh: bool,
    generation: AtomicU64,
    reservation: Option<storage::Reservation>,
    accounts: Accounts,
}

impl Accounts {
    /// Share holds and counters for an engine using a temporary test config.
    /// Dry-run diagnostics and in-memory fixtures use `new` instead.
    pub fn open(config: &Config) -> Result<Self> {
        let mut accounts = Self::new(config)?;
        let storage = {
            let mut reg = accounts.registry.lock().unwrap_or_else(|e| e.into_inner());
            storage::Store::open(config, &mut reg)?
        };
        accounts.storage = Some(Arc::new(storage));
        Ok(accounts)
    }

    pub fn new(config: &Config) -> Result<Self> {
        ensure!(config.synthetic, "synthetic profiles only");
        let options: Settings = match config.integrations.get("accounts") {
            Some(value) => serde_json::from_value(value.clone())
                .map_err(|_| anyhow::anyhow!("invalid synthetic account configuration"))?,
            None => Settings::default(),
        };
        let mut profiles = BTreeMap::from([(String::new(), String::new())]);
        let mut entries = BTreeMap::new();
        for runtime in RUNTIMES {
            if options.disabled.contains(runtime) {
                continue;
            }
            let source = if options.signed_out.contains(runtime) {
                None
            } else {
                options
                    .sources
                    .get(runtime)
                    .map_or(Some("synthetic"), Sources::source)
            };
            entries.insert(
                Login::new(runtime, ""),
                Entry {
                    source,
                    ..Default::default()
                },
            );
        }
        for (name, p) in &config.profiles {
            ensure!(label(name), "invalid profile");
            let binding = if p.share_operator {
                String::new()
            } else {
                name.clone()
            };
            profiles.insert(name.clone(), binding.clone());
            if !p.share_operator {
                for runtime in RUNTIMES {
                    if !options.disabled.contains(runtime) {
                        let source = (p.runtimes.get(runtime) == Some(&true)).then_some("profile");
                        entries.insert(
                            Login::new(runtime, &binding),
                            Entry {
                                source,
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }
        for (login, entry) in &mut entries {
            entry.state.revision = options
                .login_revisions
                .get(&login.binding)
                .and_then(|revisions| revisions.get(&login.runtime))
                .copied()
                .unwrap_or_default();
        }
        for (bot, tools) in options.bot_keys {
            ensure!(label(&bot), "invalid synthetic bot");
            for runtime in tools {
                ensure!(RUNTIMES.contains(&runtime.as_str()), "unknown runtime");
                if !options.disabled.contains(&runtime) {
                    entries.insert(
                        Login::new(&runtime, &format!("bot:{bot}")),
                        Entry {
                            source: Some("bot"),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        let mut ids = BTreeSet::new();
        for sub in options.subscriptions {
            ensure!(
                label(&sub.id) && ids.insert(sub.id.clone()),
                "invalid or duplicate subscription"
            );
            ensure!(
                RUNTIMES.contains(&sub.runtime.as_str()),
                "unknown subscription runtime"
            );
            ensure!(
                sub.antigravity_slot.is_none() || sub.runtime == "antigravity",
                "invalid subscription slot"
            );
            if !options.disabled.contains(&sub.runtime) {
                entries.insert(
                    Login::new(&sub.runtime, &format!("subscription:{}", sub.id)),
                    Entry {
                        source: Some("subscription"),
                        antigravity_slot: (sub.runtime == "antigravity"
                            && antigravity::enabled(config))
                        .then(|| sub.antigravity_slot.unwrap_or_default()),
                        configured_active: Some(sub.active),
                        state: LoginState {
                            revision: sub.revision,
                            active: sub.active,
                            ..Default::default()
                        },
                        capacity: sub.capacity,
                        ..Default::default()
                    },
                );
            }
        }
        let default = config.default_profile.clone().unwrap_or_default();
        ensure!(profiles.contains_key(&default), "missing default profile");
        Ok(Self {
            registry: Arc::new(Mutex::new(Registry {
                default,
                profiles,
                assignments: options.bot_profiles,
                probes: options.probes,
                discovery: discovery::Catalog::new(options.claude_models)?,
                entries,
            })),
            storage: None,
            poll: Arc::default(),
        })
    }

    fn access<T>(&self, write: bool, f: impl FnOnce(&mut Registry) -> Result<T>) -> Result<T> {
        let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let Some(storage) = &self.storage else {
            return f(&mut reg);
        };
        let _lock = storage.load(&mut reg)?;
        let result = f(&mut reg)?;
        if write {
            storage.save(&reg)?;
        }
        Ok(result)
    }

    pub fn readiness(&self) -> Value {
        self.readiness_at(Utc::now().timestamp())
    }

    pub fn readiness_at(&self, now: i64) -> Value {
        self.access(false, |reg| Ok(Self::report(reg, now)))
            .unwrap_or_else(|_| json!({}))
    }

    fn report(reg: &Registry, now: i64) -> Value {
        let mut result = json!({});
        for runtime in RUNTIMES {
            let own = &reg.profiles[&reg.default];
            let Some(primary) = reg.entries.get(&Login::new(runtime, own)) else {
                result[runtime] = json!({"installed":false,"authenticated":"missing"});
                continue;
            };
            let mut row = reg.project(primary, runtime, now);
            for (name, binding) in &reg.profiles {
                if name.is_empty() {
                    continue;
                }
                if let Some(entry) = reg.entries.get(&Login::new(runtime, binding)) {
                    let mut detail = reg.project(entry, runtime, now);
                    if binding.is_empty() {
                        detail["shared_login"] = json!(true);
                    }
                    row["profiles"][name] = detail;
                }
            }
            result[runtime] = row;
        }
        result
    }

    pub fn choose(&self, attempt: &Value, hop: &Value) -> Result<Lease> {
        self.choose_at(attempt, hop, Utc::now().timestamp())
    }

    pub fn choose_at(&self, attempt: &Value, hop: &Value, now: i64) -> Result<Lease> {
        let runtime = subscriptions::runtime(hop)?;
        let grant = Grant::select(attempt, runtime)?;
        self.access(false, |reg| {
            self.admit(reg, attempt, hop, grant.as_ref(), now)
        })
    }

    fn admit(
        &self,
        reg: &mut Registry,
        attempt: &Value,
        hop: &Value,
        grant: Option<&Grant>,
        now: i64,
    ) -> Result<Lease> {
        let runtime = subscriptions::runtime(hop)?;
        let bot = attempt["bot"].as_str().unwrap_or_default();
        let profile = reg.profile_for(attempt, hop);
        let binding = reg.profiles.get(&profile).context("unknown profile")?;
        let bot_login = Login::new(runtime, &format!("bot:{bot}"));
        let (login, subscription) = if let Some(sub) = grant {
            let id = &sub.id;
            let login = Login::new(runtime, &format!("subscription:{id}"));
            let entry = reg.entries.get(&login).context("unknown subscription")?;
            ensure!(
                sub.revision == Some(entry.state.revision),
                "stale subscription"
            );
            (login, Some(id.to_owned()))
        } else if reg.entries.contains_key(&bot_login) {
            (bot_login, None)
        } else {
            (Login::new(runtime, binding), None)
        };
        let entry = reg.entries.get_mut(&login).context("runtime unavailable")?;
        ensure!(entry.status(now) == "ready", "sign-in unavailable");
        ensure!(entry.state.limited_until <= now, LoginLimited);
        ensure!(
            entry.capacity.is_none_or(|max| entry.busy < max),
            "subscription busy"
        );
        let reservation = match (&self.storage, &subscription) {
            (Some(storage), Some(_)) => Some(storage.reserve(entry.state.id)?),
            _ => None,
        };
        entry.busy += 1;
        Ok(Lease {
            claude_version: entry
                .claude_version
                .as_ref()
                .and_then(|row| row["version"].as_str())
                .map(str::to_owned),
            profile,
            subscription,
            antigravity_slot: entry.antigravity_slot,
            source: entry.source.unwrap().to_owned(),
            id: entry.state.id,
            revision: entry.state.revision,
            attempt: attempt["id"]
                .as_str()
                .and_then(|s| crate::hub::segment(s).ok())
                .map(str::to_owned),
            synthetic_refresh: grant.is_some_and(|s| s.synthetic_refresh),
            generation: AtomicU64::new(entry.state.generation),
            reservation,
            login,
            accounts: self.clone(),
        })
    }

    /// Replace a synthetic subscription in place. An older lease must not
    /// publish usage against the new revision, even if it finishes later.
    pub fn refresh(&self, runtime: &str, id: &str, revision: u64, active: bool) -> Result<()> {
        let key = Login::new(runtime, &format!("subscription:{id}"));
        self.access(true, |reg| {
            let entry = reg.entries.get_mut(&key).context("unknown subscription")?;
            ensure!(
                revision > entry.state.revision,
                "stale subscription refresh"
            );
            entry.state = LoginState {
                active,
                revision,
                ..Default::default()
            };
            entry.busy = 0;
            entry.pending = None;
            entry.account = None;
            entry.models = None;
            Ok(())
        })
    }

    pub fn subscription_report(&self, now: i64) -> Vec<Value> {
        self.access(false, |reg| {
            let mut rows = Vec::new();
            for (key, entry) in &reg.entries {
                let Some(id) = key.binding.strip_prefix("subscription:") else {
                    continue;
                };
                let mut row = entry.row(now);
                row["runtime"] = json!(key.runtime);
                row["id"] = json!(id);
                row["revision"] = json!(entry.state.revision);
                row["busy"] = json!(entry.busy);
                let [input, cached, writes, hour, output] = entry.state.usage;
                row["usage"] = json!({
                    "input":input, "cached":cached, "cache_write":writes,
                    "cache_write_1h":hour, "output":output
                });
                rows.push(row);
            }
            Ok(rows)
        })
        .unwrap_or_default()
    }
}

impl Lease {
    fn matches(&self, entry: &Entry) -> bool {
        entry.state.id == self.id
            && entry.state.active
            && entry.state.revision == self.revision
            && entry.state.generation == self.generation.load(Ordering::Relaxed)
    }

    /// Bind a complete synthetic discovery response to this login. A stale
    /// discovery or broken cursor chain leaves the last report untouched.
    pub fn list_models(&self, reply: &Value) -> Result<()> {
        let models = crate::providers::listed_models(&self.login.runtime, reply)?;
        self.accounts.access(false, |reg| {
            let entry = reg
                .entries
                .get_mut(&self.login)
                .context("login unavailable")?;
            ensure!(self.matches(entry), "stale model listing");
            entry.models = Some(models);
            Ok(())
        })
    }

    pub fn record(&self, event: &Value) {
        let _ = self.try_record(event);
    }

    pub fn try_record(&self, event: &Value) -> Result<()> {
        self.try_record_at(event, Utc::now().timestamp())
    }

    pub fn record_at(&self, event: &Value, now: i64) {
        let _ = self.try_record_at(event, now);
    }

    pub fn try_record_at(&self, event: &Value, now: i64) -> Result<()> {
        if !matches!(
            event["kind"].as_str(),
            Some("tokens" | "rate_limits" | "turn_failed" | "turn_completed")
        ) {
            return Ok(());
        }
        self.accounts.access(true, |reg| {
            if event["kind"] == "rate_limits" {
                self.record_window(reg, event, now);
                return Ok(());
            }
            if let Some(entry) = reg.entries.get_mut(&self.login)
                && self.matches(entry)
            {
                entry.observe(&self.login.runtime, event, now);
            }
            Ok(())
        })
    }

    pub fn current(&self) -> bool {
        self.accounts
            .access(false, |reg| {
                Ok(reg
                    .entries
                    .get(&self.login)
                    .is_some_and(|e| self.matches(e)))
            })
            .unwrap_or(false)
    }

    /// This comparison only models synthetic identities under example.test.
    /// Project a fixed allowlist instead of retaining provider status objects.
    pub fn identity(&self, status: &Value) {
        let _ = self.try_identity(status);
    }

    pub fn try_identity(&self, status: &Value) -> Result<()> {
        let (kind, email, plan) = if status["loggedIn"] == true {
            let kind = if status["authMethod"] == "apiKey" {
                "api_key"
            } else {
                "subscription"
            };
            (kind, &status["email"], &status["subscriptionType"])
        } else {
            let account = &status["account"];
            match account["type"].as_str() {
                Some("chatgpt") => ("subscription", &account["email"], &account["planType"]),
                Some("apiKey") => ("api_key", &Value::Null, &Value::Null),
                _ => return Ok(()),
            }
        };
        let mut account = json!({"kind":kind});
        if let Some(local) = email
            .as_str()
            .and_then(|v| v.strip_suffix("@example.test"))
            .filter(|v| label(v))
        {
            account["email"] = json!(format!("{local}@example.test"));
        }
        if let Some(plan) = plan_name(plan) {
            account["plan"] = json!(plan);
        }
        let identity: [u8; 32] = Sha256::digest(json!([kind, account["email"]]).to_string()).into();
        self.accounts.access(true, |reg| {
            let entry = reg
                .entries
                .get_mut(&self.login)
                .context("login unavailable")?;
            ensure!(self.matches(entry), "stale account observation");
            if entry.state.identity.is_some_and(|known| known != identity) {
                let generation = entry
                    .state
                    .generation
                    .checked_add(1)
                    .context("generation limit")?;
                entry.state = LoginState {
                    id: self.id,
                    generation,
                    revision: entry.state.revision,
                    ..Default::default()
                };
                self.generation.store(generation, Ordering::Relaxed);
                entry.models = None;
                entry.pending = None;
            }
            entry.state.identity = Some(identity);
            entry.account = Some(account);
            Ok(())
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.accounts.storage.is_some() {
            drop(self.reservation.take());
        } else {
            let _ = self.accounts.access(false, |reg| {
                if let Some(entry) = reg.entries.get_mut(&self.login)
                    && entry.state.id == self.id
                {
                    entry.busy = entry.busy.saturating_sub(1);
                }
                Ok(())
            });
        }
    }
}
