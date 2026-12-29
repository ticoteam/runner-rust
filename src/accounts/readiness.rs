//! Compose a heartbeat without acquiring a turn lease or running a provider.
use super::{Accounts, Login, RUNTIMES, Registry};
use crate::services::{LoginCheck, compose_readiness, subscribed};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const WINDOWS: [&str; 3] = ["five_hour", "weekly", "model_weekly"];
const FOLDER: &str = "Sessions folder is not writable";

// Probe fixtures retain only observations. An account saved at probe time
// would be stale by the next heartbeat.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Probe {
    Ready,
    Missing,
    Failed,
    Unknown,
    Unwritable,
}

pub(super) type Probes = BTreeMap<String, BTreeMap<String, Probe>>;

struct Snapshot {
    default: String,
    assignments: BTreeMap<String, String>,
    keys: BTreeMap<Login, &'static str>,
    logins: Value,
}

fn status(row: &Value) -> &'static str {
    match row["authenticated"].as_str() {
        Some("rejected") => "rejected",
        Some("failed") => "failed",
        Some("missing") => "missing",
        Some("ready") => "ready",
        _ => "unknown",
    }
}

fn priority(row: &Value) -> usize {
    match status(row) {
        "rejected" => 0,
        "failed" => 1,
        "missing" => 2,
        "unknown" => 3,
        _ => 4,
    }
}

impl Registry {
    fn login_row(&self, name: &str, runtime: &str, now: i64) -> Value {
        let binding = &self.profiles[name];
        let Some(entry) = self.entries.get(&Login::new(runtime, binding)) else {
            return json!({"installed":false,"authenticated":"missing"});
        };
        let mut row = self.project(entry, runtime, now);
        let probe = self.probes.get(name).and_then(|p| p.get(runtime));
        if entry.status(now) == "ready" {
            match probe {
                Some(Probe::Unwritable) => {
                    row["authenticated"] = json!("failed");
                    row["data_problem"] = json!(FOLDER);
                }
                Some(Probe::Missing) => row["authenticated"] = json!("missing"),
                Some(Probe::Failed) => row["authenticated"] = json!("failed"),
                Some(Probe::Unknown) => row["authenticated"] = json!("unknown"),
                Some(Probe::Ready) | None => {}
            }
        }
        if status(&row) != "ready" {
            row.as_object_mut().unwrap().retain(|field, value| {
                !matches!(field.as_str(), "account" | "listed_models" | "key_source")
                    && (!WINDOWS.contains(&field.as_str()) || value["origin"] == "subscription")
            });
        }
        row
    }

    fn snapshot(&self, now: i64) -> Snapshot {
        let mut logins = json!({});
        for runtime in RUNTIMES {
            for name in self.profiles.keys() {
                logins[runtime][name] = self.login_row(name, runtime, now);
            }
        }
        let keys = self
            .entries
            .iter()
            .filter(|(login, _)| login.binding.starts_with("bot:"))
            .map(|(login, entry)| (login.clone(), entry.status(now)))
            .collect();
        Snapshot {
            default: self.default.clone(),
            assignments: self.assignments.clone(),
            keys,
            logins,
        }
    }
}

impl Snapshot {
    fn profile<'a>(&'a self, bot: &str, entry: &'a Value, computer: bool) -> &'a str {
        if computer {
            return &self.default;
        }
        entry["profile"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| self.assignments.get(bot).map(String::as_str))
            .unwrap_or(&self.default)
    }

    fn compose(mut self, assignments: &Value, computer: bool) -> Value {
        let mut used = BTreeMap::<String, BTreeSet<String>>::new();
        let mut missing_keys = BTreeSet::new();
        let mut report = compose_readiness(assignments, |bot, entry, config| {
            let runtime = match config["runtime"].as_str().unwrap_or_default() {
                "agy" => "antigravity",
                "claude-code" => "claude",
                runtime => runtime,
            };
            if !RUNTIMES.contains(&runtime) {
                return LoginCheck::default();
            }
            let profile = self.profile(bot, entry, computer);
            let login = &self.logins[runtime][profile];
            if login.is_null() {
                return LoginCheck {
                    profile: Some(String::new()),
                    status: Some("missing"),
                    problem: Some("Profile not on this computer"),
                    ..Default::default()
                };
            }
            used.entry(runtime.to_owned())
                .or_default()
                .insert(profile.to_owned());
            let mut check = LoginCheck {
                profile: Some(profile.to_owned()),
                unavailable: login["installed"] != true,
                status: Some(status(login)),
                data_problem: login["data_problem"].is_string().then_some(FOLDER),
                problem: None,
            };
            let key = self.keys.get(&Login::new(runtime, &format!("bot:{bot}")));
            let gateway = config["model"]
                .as_str()
                .is_some_and(|m| m.trim().starts_with("tico-"));
            let needs_key = runtime == "pi" && !gateway;
            if needs_key && key.is_none() {
                missing_keys.insert(bot.to_owned());
            }
            if !subscribed(entry, runtime) && check.data_problem.is_none() {
                if let Some(&state) = key {
                    check.status = Some(state);
                } else if needs_key {
                    check.status = Some("missing");
                    check.problem = Some("OpenRouter API key required");
                } else if runtime == "pi" {
                    check.status = Some("ready");
                }
            }
            check
        });
        let own = if computer { self.default.as_str() } else { "" };
        // The assignment-only report may use aliases. Each installed tool
        // has one canonical entry on the managed wire.
        report["runtimes"] = json!({});
        for runtime in RUNTIMES {
            let names = used.entry(runtime.to_owned()).or_default();
            if names.is_empty() {
                names.insert(own.to_owned());
            }
            let logins = self.logins[runtime].take();
            let mut row = summarize(runtime, logins, names, own);
            if runtime == "pi" && row["installed"] == true {
                if missing_keys.is_empty() {
                    row["authenticated"] = json!("ready");
                    row["detail"] = json!("OpenRouter API key configured");
                } else {
                    row["authenticated"] = json!("missing");
                    let bots = missing_keys.iter().cloned().collect::<Vec<_>>().join(", ");
                    let detail = format!("OpenRouter API key grant required ({bots})");
                    row["detail"] = json!(detail.chars().take(500).collect::<String>());
                    row.as_object_mut().unwrap().remove("account");
                }
            }
            report["runtimes"][runtime] = row;
        }
        report
    }
}

fn summarize(runtime: &str, logins: Value, names: &BTreeSet<String>, own: &str) -> Value {
    // Sorted names break ties. All named rows remain available to the
    // separate profile report, including ones unused by current assignments.
    let worst = names
        .iter()
        .min_by_key(|name| priority(&logins[*name]))
        .unwrap();
    let mut row = logins[worst].clone();
    let fields = row.as_object_mut().unwrap();
    for key in WINDOWS {
        fields.remove(key);
    }
    fields.remove("key_source");
    if names.len() > 1 || !worst.is_empty() {
        let details = names
            .iter()
            .map(|name| {
                let state = status(&logins[name]);
                if name.is_empty() {
                    state.to_owned()
                } else {
                    format!("{name}: {state}")
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        row["detail"] = json!(details.chars().take(500).collect::<String>());
    }
    let active = &logins[own];
    let ready = names.contains(own) && status(active) == "ready";
    for field in WINDOWS {
        if let Some(window) = active.get(field)
            && (ready || window["origin"] == "subscription")
        {
            row[field] = window.clone();
        }
    }
    if ready
        && own.is_empty()
        && let Some(source) = active.get("key_source")
    {
        let name = match runtime {
            "codex" => Some("OPENAI_API_KEY"),
            "claude" => Some("ANTHROPIC_API_KEY"),
            _ => None,
        };
        if let Some(name) = name {
            row["key"] = json!({"name":name,"source":source});
        }
    }
    row["profiles"] = logins;
    row
}

impl Accounts {
    /// Returns the composed document before the supervisor splits profile
    /// metadata into its own report and applies the negotiated wire limits.
    pub fn assignment_readiness_at(
        &self,
        assignments: &Value,
        computer: bool,
        now: i64,
    ) -> Result<Value> {
        let snapshot = self.access(false, |reg| {
            reg.discovery.refresh(&mut reg.entries, now)?;
            Ok(reg.snapshot(now))
        })?;
        Ok(snapshot.compose(assignments, computer))
    }
}
