//! Synthetic account metadata and admission. No provider homes, environment,
//! key material or network clients enter this module. A revision invalidates
//! late observations from every lease that used the previous sign-in.
use crate::state::Config;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
};

const RUNTIMES: [&str; 4] = ["codex", "claude", "antigravity", "pi"];

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    bot_profiles: BTreeMap<String, String>,
    sources: BTreeMap<String, Sources>,
    subscriptions: Vec<Subscription>,
    disabled: BTreeSet<String>,
    signed_out: BTreeSet<String>,
    bot_keys: BTreeMap<String, BTreeSet<String>>,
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
}

#[derive(Clone, Ord, PartialOrd, Eq, PartialEq)]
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
    revision: u64,
    capacity: Option<usize>,
    busy: usize,
    refused_until: i64,
    limited_until: i64,
    account: Option<Value>,
    models: Option<Vec<Value>>,
    windows: BTreeMap<String, Value>,
    usage: [u64; 5],
}

impl Entry {
    fn status(&self, now: i64) -> &'static str {
        if self.source.is_none() {
            "missing"
        } else if self.refused_until > now {
            "rejected"
        } else {
            "ready"
        }
    }

    fn row(&self, now: i64) -> Value {
        let mut row = json!({"installed":true,"authenticated":self.status(now)});
        if self.status(now) == "ready" {
            if let Some(account) = &self.account {
                row["account"] = account.clone();
            }
            if let Some(models) = &self.models {
                row["listed_models"] = json!(models);
            }
            for (field, window) in &self.windows {
                if epoch(&window["resets_at"]).is_none_or(|t| t > now) {
                    row[field] = window.clone();
                }
            }
        }
        if self.limited_until > now {
            row["limited_until"] = json!(self.limited_until);
        }
        if let Some(source @ ("computer" | "shared" | "terminal")) = self.source {
            row["key_source"] = json!(source);
        }
        row
    }

    fn observe(&mut self, event: &Value, subscription: Option<&str>, now: i64) {
        match event["kind"].as_str() {
            Some("tokens") => {
                for (sum, key) in self.usage.iter_mut().zip([
                    "input",
                    "cached",
                    "cache_write",
                    "cache_write_1h",
                    "output",
                ]) {
                    *sum = sum.saturating_add(event["usage"][key].as_u64().unwrap_or_default());
                }
            }
            Some("rate_limits") => {
                let field = match event["window_minutes"].as_u64() {
                    Some(300) => "five_hour",
                    Some(10080) => "weekly",
                    None if event["scope"] == "model" => "model_weekly",
                    _ => return,
                };
                let percent = &event["used_percent"];
                if !percent.is_null()
                    && !percent.as_f64().is_some_and(|p| (0.0..=100.0).contains(&p))
                {
                    return;
                }
                let reset = &event["resets_at"];
                if !reset.is_null() && epoch(reset).is_none_or(|t| t <= now) {
                    return;
                }
                let mut row = json!({"used_percent":percent,"resets_at":reset,"origin":"computer"});
                if let Some(id) = subscription {
                    row["origin"] = json!("subscription");
                    row["subscription_id"] = json!(id);
                }
                if let Some(status @ ("rejected" | "allowed" | "allowed_warning")) =
                    event["status"].as_str()
                {
                    row["status"] = json!(status);
                }
                self.windows.insert(field.into(), row);
                if let Some(plan) = plan_name(&event["plan_type"]) {
                    self.account.get_or_insert_with(|| json!({}))["plan"] = json!(plan);
                }
            }
            Some("turn_failed")
                if event["auth_rejected"] == true || event["code"] == "api_error_401" =>
            {
                self.refused_until = now.saturating_add(300);
            }
            Some("turn_failed") if event["limit"] == true => {
                let reset = epoch(&event["resets_at"]).filter(|t| *t > now);
                let window = self
                    .windows
                    .iter()
                    .filter(|(k, v)| {
                        k.as_str() != "model_weekly"
                            && (v["used_percent"].as_f64() == Some(100.0)
                                || v["status"] == "rejected")
                    })
                    .filter_map(|(_, v)| epoch(&v["resets_at"]))
                    .filter(|t| *t > now)
                    .max();
                self.limited_until = if event["capacity"] == true {
                    now.saturating_add(120)
                } else {
                    reset.or(window).unwrap_or(now.saturating_add(1800))
                };
            }
            Some("turn_completed") if event["status"] == "completed" => {
                self.refused_until = 0;
                self.limited_until = 0;
            }
            _ => {}
        }
    }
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
            "free" | "plus" | "pro" | "team" | "enterprise" | "business" | "max" | "edu"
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
    entries: BTreeMap<Login, Entry>,
}

#[derive(Clone)]
pub struct Accounts(Arc<Mutex<Registry>>);

pub struct Lease {
    pub profile: String,
    pub source: String,
    pub subscription: Option<String>,
    login: Login,
    revision: u64,
    accounts: Accounts,
}

impl Accounts {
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
            if !options.disabled.contains(&sub.runtime) {
                entries.insert(
                    Login::new(&sub.runtime, &format!("subscription:{}", sub.id)),
                    Entry {
                        source: sub.active.then_some("subscription"),
                        revision: sub.revision,
                        capacity: sub.capacity,
                        ..Default::default()
                    },
                );
            }
        }
        let default = config.default_profile.clone().unwrap_or_default();
        ensure!(profiles.contains_key(&default), "missing default profile");
        Ok(Self(Arc::new(Mutex::new(Registry {
            default,
            profiles,
            assignments: options.bot_profiles,
            entries,
        }))))
    }

    fn inner(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn readiness(&self) -> Value {
        self.readiness_at(Utc::now().timestamp())
    }

    pub fn readiness_at(&self, now: i64) -> Value {
        let reg = self.inner();
        let mut result = json!({});
        for runtime in RUNTIMES {
            let own = &reg.profiles[&reg.default];
            let Some(primary) = reg.entries.get(&Login::new(runtime, own)) else {
                result[runtime] = json!({"installed":false,"authenticated":"missing"});
                continue;
            };
            let mut row = primary.row(now);
            for (name, binding) in &reg.profiles {
                if name.is_empty() {
                    continue;
                }
                if let Some(entry) = reg.entries.get(&Login::new(runtime, binding)) {
                    let mut detail = entry.row(now);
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
        let mut reg = self.inner();
        let runtime = hop["runtime"]
            .as_str()
            .or_else(|| hop["harness"].as_str())
            .context("missing provider")?;
        let runtime = if runtime == "claude-code" {
            "claude"
        } else {
            runtime
        };
        let bot = attempt["bot"].as_str().unwrap_or_default();
        let requested = attempt["profile"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| hop["profile"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| reg.assignments.get(bot).map(String::as_str));
        let profile = if attempt["computer_logins_v1"] == true {
            reg.default.clone()
        } else {
            requested.unwrap_or(&reg.default).to_owned()
        };
        let binding = reg.profiles.get(&profile).context("unknown profile")?;
        let delivered = attempt["subscriptions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["runtime"] == runtime);
        let bot_login = Login::new(runtime, &format!("bot:{bot}"));
        let (login, subscription) = if let Some(sub) = delivered {
            ensure!(sub.get("value").is_none(), "synthetic metadata only");
            let id = sub["id"]
                .as_str()
                .filter(|s| label(s))
                .context("missing subscription id")?;
            let login = Login::new(runtime, &format!("subscription:{id}"));
            let entry = reg.entries.get(&login).context("unknown subscription")?;
            ensure!(
                sub["revision"].as_u64() == Some(entry.revision),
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
        ensure!(entry.limited_until <= now, "usage limit reached");
        ensure!(
            entry.capacity.is_none_or(|max| entry.busy < max),
            "subscription busy"
        );
        entry.busy += 1;
        Ok(Lease {
            profile,
            subscription,
            source: entry.source.unwrap().to_owned(),
            revision: entry.revision,
            login,
            accounts: self.clone(),
        })
    }

    /// Replace a synthetic subscription in place. An older lease must not
    /// publish usage against the new revision, even if it finishes later.
    pub fn refresh(&self, runtime: &str, id: &str, revision: u64, active: bool) -> Result<()> {
        let mut reg = self.inner();
        let key = Login::new(runtime, &format!("subscription:{id}"));
        let entry = reg.entries.get_mut(&key).context("unknown subscription")?;
        ensure!(revision > entry.revision, "stale subscription refresh");
        *entry = Entry {
            source: active.then_some("subscription"),
            revision,
            capacity: entry.capacity,
            ..Default::default()
        };
        Ok(())
    }

    pub fn subscription_report(&self, now: i64) -> Vec<Value> {
        self.inner().entries.iter().filter_map(|(key,entry)| {
            let id = key.binding.strip_prefix("subscription:")?;
            let mut row = entry.row(now);
            row["runtime"] = json!(key.runtime);
            row["id"] = json!(id);
            row["revision"] = json!(entry.revision);
            row["busy"] = json!(entry.busy);
            let [input,cached,writes,hour,output] = entry.usage;
            row["usage"] = json!({"input":input,"cached":cached,"cache_write":writes,"cache_write_1h":hour,"output":output});
            Some(row)
        }).collect()
    }
}

impl Lease {
    /// Bind a complete synthetic discovery response to this login. A stale
    /// discovery or broken cursor chain leaves the last report untouched.
    pub fn list_models(&self, reply: &Value) -> Result<()> {
        let models = crate::providers::listed_models(&self.login.runtime, reply)?;
        let mut reg = self.accounts.inner();
        let entry = reg
            .entries
            .get_mut(&self.login)
            .context("login unavailable")?;
        ensure!(entry.revision == self.revision, "stale model listing");
        entry.models = Some(models);
        Ok(())
    }

    pub fn record(&self, event: &Value) {
        self.record_at(event, Utc::now().timestamp());
    }

    pub fn record_at(&self, event: &Value, now: i64) {
        let mut reg = self.accounts.inner();
        if let Some(entry) = reg.entries.get_mut(&self.login)
            && entry.revision == self.revision
        {
            entry.observe(event, self.subscription.as_deref(), now);
        }
    }

    pub fn current(&self) -> bool {
        self.accounts
            .inner()
            .entries
            .get(&self.login)
            .is_some_and(|entry| entry.revision == self.revision && entry.source.is_some())
    }

    /// This comparison only models synthetic identities under example.test.
    /// Project a fixed allowlist instead of retaining provider status objects.
    pub fn identity(&self, status: &Value) {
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
                _ => return,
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
        let mut reg = self.accounts.inner();
        if let Some(entry) = reg.entries.get_mut(&self.login)
            && entry.revision == self.revision
        {
            if entry
                .account
                .as_ref()
                .is_some_and(|a| a["email"] != account["email"])
            {
                entry.windows.clear();
                entry.models = None;
                entry.limited_until = 0;
            }
            entry.account = Some(account);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut reg = self.accounts.inner();
        if let Some(entry) = reg.entries.get_mut(&self.login)
            && entry.revision == self.revision
        {
            entry.busy = entry.busy.saturating_sub(1);
        }
    }
}
