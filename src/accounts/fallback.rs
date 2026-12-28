//! Project local availability into route choices without activating a subscription.
//! Admission rechecks this snapshot at the point of use.
use super::{Accounts, Grant, Login, Registry, epoch, subscriptions};
use crate::providers::choices;
use anyhow::Result;
use chrono::Utc;
use serde_json::{Value, json};

impl Registry {
    pub(super) fn profile_for(&self, attempt: &Value, hop: &Value) -> String {
        if attempt["computer_logins_v1"] == true {
            return self.default.clone();
        }
        let bot = attempt["bot"].as_str().unwrap_or_default();
        attempt["profile"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| hop["profile"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| self.assignments.get(bot).map(String::as_str))
            .unwrap_or(&self.default)
            .to_owned()
    }
}

pub(crate) struct Routes {
    pub providers: Vec<Value>,
    pub unavailable: Option<Value>,
    pub company: bool,
}

impl Accounts {
    pub(crate) fn routes(&self, attempt: &Value) -> Result<Routes> {
        let mut config = attempt["config"].clone();
        if !config["fallback"].is_object()
            && !config["default_fallbacks"].is_array()
            && !config["fallback_models"].is_array()
        {
            return Ok(Routes {
                providers: choices(&config),
                unavailable: None,
                company: false,
            });
        }
        let now = Utc::now().timestamp();
        let bot = attempt["bot"].as_str().unwrap_or_default();
        let gateway = config["synthetic_integrations"]["gateway"] == true;
        self.access(false, |reg| {
            let profile = reg.profile_for(attempt, &config);
            let binding = reg.profiles.get(&profile);
            let local = |runtime: &str| {
                let key = Login::new(runtime, &format!("bot:{bot}"));
                if let Some(entry) = reg.entries.get(&key) {
                    return Some((entry, true));
                }
                reg.entries
                    .get(&Login::new(runtime, binding?))
                    .map(|entry| (entry, false))
            };
            if local("pi").is_some_and(|(entry, own)| own && entry.status(now) == "ready") {
                config["pi_ready"] = json!(true);
            }
            if gateway {
                config["gateway_ready"] = json!(true);
            }
            let mark = |row: &mut Value| {
                let Ok(runtime) = subscriptions::runtime(row) else {
                    return;
                };
                if Grant::select(attempt, runtime).is_ok_and(|grant| grant.is_some()) {
                    row["subscribed"] = json!(true);
                    return;
                }
                let held = |name: &str| {
                    attempt["_login_holds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|hold| {
                            let owner = hold["profile"].as_str().unwrap_or_default();
                            let same = binding.is_some_and(|b| {
                                reg.profiles.get(owner).map_or(owner, String::as_str) == b
                            });
                            same && hold["runtime"] == name
                                && epoch(&hold["until"]).is_some_and(|until| until > now)
                        })
                };
                let available = local(runtime).is_some_and(|(entry, own)| {
                    entry.status(now) == "ready"
                        && entry.state.limited_until <= now
                        && (own || runtime == "pi" || !held(runtime))
                });
                if !available {
                    row["ready"] = json!(false);
                }
            };
            if let Some(row) = config.get_mut("fallback") {
                mark(row);
            }
            for key in ["default_fallbacks", "fallback_models"] {
                if let Some(rows) = config.get_mut(key).and_then(Value::as_array_mut) {
                    for row in rows {
                        mark(row);
                    }
                }
            }
            let mut routes = choices(&config);
            let mut unavailable = crate::providers::named_route(&config);
            let company = routes
                .get(1)
                .is_some_and(|first| Some(first) != unavailable.as_ref());
            for hop in routes.iter_mut().skip(1).chain(unavailable.iter_mut()) {
                if gateway
                    && hop["model"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("tico-"))
                {
                    // Never reset the age of the borrowed key on a hop.
                    hop["synthetic_integrations"] = json!({"gateway":true});
                    if let Some(age) = config["synthetic_integrations"].get("gateway_age_seconds") {
                        hop["synthetic_integrations"]["gateway_age_seconds"] = age.clone();
                    }
                }
                if let Some(profile) = config.get("profile") {
                    hop["profile"] = profile.clone();
                }
            }
            Ok(Routes {
                providers: routes,
                unavailable,
                company,
            })
        })
    }
}
