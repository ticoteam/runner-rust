//! Virtual profiles and the loopback login queue. Logins are booleans with
//! revisions. Removal can delete `profiles/<name>` in the private temporary
//! directory. No other directory label becomes a filesystem path.
use crate::{
    accounts::{Accounts, antigravity},
    hub::{Hub, Refusal, segment},
    state::Config,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::{Instant, timeout_at};

mod folders;
mod registration;
mod reload;
mod removal;
pub use folders::folder;
pub(crate) use registration::{add, login, save};
pub use reload::{Reload, reload};
pub use removal::remove;

/// Normalize both registration and fixture inputs for account admission.
/// Reading never changes the file.
pub fn decode(mut raw: Value) -> Result<Config> {
    ensure!(raw["synthetic"] == true, "expected synthetic configuration");
    let mut labels = folders::take(&mut raw)?;
    if let Some(profiles) = raw.get_mut("profiles").and_then(Value::as_object_mut) {
        for (name, entry) in profiles {
            segment(name)?;
            let fields = entry.as_object_mut().context("invalid profile")?;
            if let Some(dir) = fields.remove("dir") {
                let dir = dir.as_str().context("invalid profile directory")?;
                if dir == folders::own(name) {
                    labels.remove(name);
                } else {
                    labels.insert(name.clone(), folders::foreign(dir)?.to_owned());
                }
                fields.entry("share_operator").or_insert(json!(false));
            }
            ensure!(
                fields
                    .keys()
                    .all(|k| matches!(k.as_str(), "share_operator" | "runtimes")),
                "invalid profile metadata"
            );
        }
    }
    folders::put(&mut raw, labels)?;
    // An empty local assignment falls through to the computer default.
    if let Some(current) = raw
        .get_mut("integrations")
        .and_then(|i| i.get_mut("accounts"))
        .and_then(|a| a.get_mut("bot_profiles"))
        .and_then(Value::as_object_mut)
    {
        current.retain(|_, name| name.as_str() != Some(""));
    }
    if let Some(old) = raw.as_object_mut().and_then(|m| m.remove("bot_profiles")) {
        let assignments = old.as_object().context("invalid profile assignments")?;
        let accounts = accounts_mut(&mut raw["integrations"])?;
        if accounts["bot_profiles"].is_null() {
            accounts["bot_profiles"] = json!({});
        }
        let current = accounts["bot_profiles"]
            .as_object_mut()
            .context("invalid profile assignments")?;
        for (bot, value) in assignments {
            let name = value.as_str().context("invalid profile assignment")?;
            if name.is_empty() {
                continue;
            }
            ensure!(
                current.get(bot).is_none_or(|v| v == name),
                "conflicting profile assignment"
            );
            current.insert(bot.clone(), value.clone());
        }
    }
    Ok(serde_json::from_value(raw)?)
}

fn accounts_mut(integrations: &mut Value) -> Result<&mut Value> {
    if integrations.is_null() {
        *integrations = json!({});
    }
    ensure!(integrations.is_object(), "invalid integrations");
    if integrations["accounts"].is_null() {
        integrations["accounts"] = json!({});
    }
    ensure!(integrations["accounts"].is_object(), "invalid accounts");
    Ok(&mut integrations["accounts"])
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[default]
    SignIn,
    SignOut,
    Switch,
    UseSharedKey,
    Remove,
    Connect,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    SignedIn,
    SignedOut,
    Unknown,
}

/// Deliberately ignore unrelated wire fields. No terminal output, pasted
/// input, link, credential or arbitrary error text can reach a report.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Work {
    #[serde(default)]
    kind: Action,
    runtime: String,
    #[serde(default)]
    profile: String,
    synthetic_status: Option<Status>,
    subscription_kind: Option<String>,
    antigravity_fixture: Option<antigravity::Scenario>,
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    binding: String,
    runtime: String,
    removing: bool,
    plan: Option<antigravity::Scenario>,
    checked: bool,
    before: Value,
}

impl Target {
    fn conflicts(&self, other: &Self) -> bool {
        self.binding == other.binding
            && (self.runtime == other.runtime || self.removing || other.removing)
    }
}

impl Work {
    fn parse(row: &Value, config: &Config) -> Option<Self> {
        let work = serde_json::from_value::<Self>(row.clone()).ok()?;
        if work.runtime == "antigravity"
            && work.kind == Action::Connect
            && antigravity::enabled(config)
            && !row.as_object()?.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "id" | "kind"
                        | "runtime"
                        | "profile"
                        | "subscription_kind"
                        | "synthetic_status"
                        | "antigravity_fixture"
                )
            })
        {
            return None;
        }
        Some(work)
    }

    fn target(&self, config: &Config) -> Result<Target> {
        let runtime = self.runtime.as_str();
        let accounts = &config.integrations["accounts"];
        ensure!(
            matches!(runtime, "codex" | "claude" | "antigravity")
                && !accounts["disabled"]
                    .as_array()
                    .is_some_and(|disabled| disabled.iter().any(|s| s == runtime)),
            "browser login unavailable"
        );
        let default = config.default_profile.as_deref().unwrap_or_default();
        let named = !self.profile.is_empty();
        ensure!(
            !named || matches!(self.kind, Action::SignOut | Action::Remove),
            "use the computer login"
        );
        let name = if named {
            self.profile.as_str()
        } else {
            default
        };
        let binding = if name.is_empty() {
            ""
        } else {
            let profile = config.profiles.get(name).context("unknown profile")?;
            ensure!(!named || !profile.share_operator, "shared login");
            if profile.share_operator { "" } else { name }
        };
        if self.kind == Action::Remove {
            ensure!(named && name != default, "cannot remove default");
        }
        if self.kind == Action::UseSharedKey {
            ensure!(binding.is_empty(), "isolated login");
        }
        if runtime == "antigravity" {
            ensure!(
                !named && self.kind != Action::Switch,
                "unsupported operation"
            );
        }
        if self.kind == Action::Switch {
            ensure!(
                runtime != "claude" || !cfg!(target_os = "macos"),
                "switch unavailable"
            );
        }
        if self.kind == Action::Connect {
            ensure!(
                runtime == "claude" || self.subscription_kind.as_deref() != Some("claude_login"),
                "invalid subscription kind"
            );
        }
        let plan = self.kind == Action::Connect
            && runtime == "antigravity"
            && antigravity::enabled(config);
        ensure!(
            self.antigravity_fixture.is_none() || plan,
            "Antigravity fixture unavailable"
        );
        if plan {
            ensure!(
                matches!(
                    self.subscription_kind.as_deref(),
                    None | Some("antigravity_login")
                ),
                "invalid subscription kind"
            );
        }
        Ok(Target {
            binding: binding.to_owned(),
            runtime: runtime.to_owned(),
            removing: self.kind == Action::Remove,
            plan: plan.then(|| self.antigravity_fixture.unwrap_or_default()),
            checked: false,
            before: json!([
                default,
                config.profiles.get(name),
                accounts["sources"][runtime],
                accounts["signed_out"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r == runtime)),
                accounts["login_revisions"][binding][runtime]
            ]),
        })
    }

    fn verified(&self, target: &Target) -> bool {
        match self.synthetic_status {
            None => true,
            Some(Status::SignedIn) => {
                matches!(self.kind, Action::Switch | Action::SignIn | Action::Connect)
            }
            Some(Status::SignedOut) => matches!(self.kind, Action::SignOut | Action::Remove),
            // An inconclusive computer logout still suppresses automatic
            // key login. An inconclusive removal keeps the entire profile.
            Some(Status::Unknown) => self.kind == Action::SignOut && target.binding.is_empty(),
        }
    }

    /// Re-read after confirmation. A replacement login must never receive a
    /// delayed operation meant for its predecessor. Commit all edits together.
    fn apply(&self, config: &Config, target: &Target) -> Result<Report> {
        let mut next = current(config)?;
        ensure!(self.target(&next)? == *target, "login changed");
        let accounts = accounts_mut(&mut next.integrations)?;
        let runtime = self.runtime.as_str();
        let binding = target.binding.as_str();
        let mut folder = None;
        let enabling = matches!(self.kind, Action::SignIn | Action::Switch);
        let mut report = if enabling {
            Report("signed_in", "Signed in")
        } else {
            Report("signed_out", "Signed out")
        };
        if self.kind == Action::UseSharedKey {
            if accounts["sources"][runtime]["key_off"] == true {
                accounts["sources"][runtime]["key_off"] = json!(false);
            }
            report = Report("done", "Shared sign-in enabled");
        }
        if binding.is_empty() {
            if accounts["signed_out"].is_null() {
                accounts["signed_out"] = json!([]);
            }
            let signed_out = accounts["signed_out"]
                .as_array_mut()
                .context("invalid sign-out markers")?;
            signed_out.retain(|r| r != runtime);
            if self.kind == Action::SignOut {
                signed_out.push(json!(runtime));
                if self.synthetic_status == Some(Status::Unknown) {
                    report = FAILED;
                } else if accounts["sources"][runtime]["login"] == true {
                    accounts["sources"][runtime]["login"] = json!(false);
                }
            } else if enabling {
                accounts["sources"][runtime]["login"] = json!(true);
                accounts["sources"][runtime]["key_off"] = json!(true);
            }
        } else if self.kind != Action::UseSharedKey {
            let profile = next.profiles.get_mut(binding).context("missing profile")?;
            profile.runtimes.insert(runtime.to_owned(), enabling);
            if self.kind == Action::Remove {
                if profile.runtimes.values().any(|on| *on) {
                    report = Report("done", "Other logins still use this profile");
                } else {
                    folder = removal::unlist(&mut next, binding)?;
                    report = Report("done", "Profile removed");
                }
            }
        }
        if enabling {
            let accounts = accounts_mut(&mut next.integrations)?;
            registration::replaced(accounts, binding, runtime)?;
        }
        Accounts::new(&next)?;
        next.save()?;
        removal::discard(folder);
        Ok(report)
    }
}

fn current(config: &Config) -> Result<Config> {
    let local = Config::open(&config.path)?;
    ensure!(
        local.url == config.url && local.integrations["profile_logins"] == true,
        "login relay disabled or changed"
    );
    Accounts::new(&local)?;
    Ok(local)
}

#[derive(Clone, Copy)]
struct Report(&'static str, &'static str);

const FAILED: Report = Report("failed", "Synthetic login could not be verified");

impl Report {
    async fn send(self, hub: &Hub, id: &str) -> Result<Value> {
        let body = json!({"state":self.0,"message":self.1,"url":"","code":"","lines":[]});
        hub.post(
            &format!("runner-logins/{id}/report"),
            &body,
            &format!("login:{id}:{}", self.0),
        )
        .await
    }
}

enum Step {
    Waiting(Work, Target, Instant),
    Report(Report),
    Acknowledged,
}

/// One supervisor owns this queue. Outstanding confirmations have made no
/// local changes, so shutdown can discard them without any cleanup.
#[derive(Default)]
pub struct Logins {
    steps: BTreeMap<String, Step>,
}

impl Logins {
    pub fn busy(&self) -> bool {
        self.steps
            .values()
            .any(|step| !matches!(step, Step::Acknowledged))
    }

    pub async fn poll(&mut self, config: &Config, hub: &Hub) -> Result<bool> {
        current(config)?;
        // Share one network budget across the whole queue. A slow endpoint
        // cannot add a full request timeout for each row during shutdown.
        let deadline = Instant::now() + Duration::from_secs(2);
        let Ok(reply) = timeout_at(deadline, hub.get("runner-logins")).await else {
            return Ok(false);
        };
        let reply = reply?;
        let rows = reply["logins"].as_array().context("invalid login queue")?;
        let mut queue = BTreeMap::new();
        for row in rows {
            let id = segment(row["id"].as_str().context("missing login id")?)?;
            ensure!(queue.insert(id, row).is_none(), "duplicate login id");
        }
        self.steps.retain(|id, _| queue.contains_key(id.as_str()));
        let mut changed = false;
        let mut held = Vec::new();
        for (id, row) in queue {
            if Instant::now() >= deadline {
                break;
            }
            let step = match self.steps.remove(id) {
                Some(Step::Waiting(work, target, since)) => {
                    if Work::parse(row, config).as_ref() == Some(&work)
                        && since.elapsed() < Duration::from_secs(30)
                    {
                        Step::Waiting(work, target, since)
                    } else {
                        Step::Report(FAILED)
                    }
                }
                Some(step) => step,
                None => {
                    let local = current(config)?;
                    let prepared = Work::parse(row, &local)
                        .and_then(|w| w.target(&local).ok().map(|target| (w, target)));
                    match prepared {
                        Some((work, target))
                            if work.verified(&target)
                                && !held.iter().any(|other| target.conflicts(other))
                                && !self.steps.values().any(|s| {
                                    matches!(s, Step::Waiting(_, other, _) if target.conflicts(other))
                                }) =>
                        {
                            Step::Waiting(work, target, Instant::now())
                        }
                        _ => Step::Report(FAILED),
                    }
                }
            };
            let next = if let Step::Waiting(work, mut target, since) = step {
                held.push(target.clone());
                match timeout_at(deadline, advance(config, hub, id, &work, &mut target)).await {
                    Ok(Ok((result, edited))) => {
                        changed |= edited;
                        result
                    }
                    Ok(Err(e)) if !e.downcast_ref::<Refusal>().is_some_and(Refusal::retry) => {
                        Step::Report(FAILED)
                    }
                    _ => Step::Waiting(work, target, since),
                }
            } else {
                step
            };
            let next = if let Step::Report(report) = next {
                if matches!(timeout_at(deadline, report.send(hub, id)).await, Ok(Ok(_))) {
                    Step::Acknowledged
                } else {
                    Step::Report(report)
                }
            } else {
                next
            };
            self.steps.insert(id.to_owned(), next);
        }
        Ok(changed)
    }
}

async fn advance(
    config: &Config,
    hub: &Hub,
    id: &str,
    work: &Work,
    target: &mut Target,
) -> Result<(Step, bool)> {
    if work.kind == Action::Connect {
        if work.runtime == "antigravity" {
            let local = current(config)?;
            ensure!(
                work.target(&local)?.plan == target.plan,
                "plan fixture changed"
            );
            if let Some(scenario) = target.plan
                && !target.checked
            {
                antigravity::connect(&local, scenario).await?;
                // Retry a lost hub acknowledgment without another ACP session.
                target.checked = true;
            }
        }
        let reply = hub
            .post(
                &format!("runner-logins/{id}/subscription"),
                &json!({"value":"synthetic"}),
                &format!("connect:{id}"),
            )
            .await?;
        let next = match reply["state"].as_str() {
            Some("done") => Step::Report(Report("done", "Plan connected")),
            Some("cancelled" | "expired") => Step::Acknowledged,
            _ => Step::Report(FAILED),
        };
        return Ok((next, false));
    }
    if matches!(work.kind, Action::Switch | Action::Remove) {
        let reply = Report("finishing", "").send(hub, id).await?;
        match reply["state"].as_str() {
            Some("finishing") => {}
            Some("cancelled" | "expired" | "failed") => return Ok((Step::Acknowledged, false)),
            _ => return Ok((Step::Report(FAILED), false)),
        }
    }
    Ok((Step::Report(work.apply(config, target)?), true))
}
