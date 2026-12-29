//! Loopback-only model subscriptions. A grant is a reference to an enabled
//! entry in the fixture. Neither the hub nor a hop can create an account.
use super::{Accounts, Entry, Lease, Login, RUNTIMES, Registry, epoch, label, plan_name, window};
use crate::hub::{Hub, Refusal, segment};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ops::Bound::{Excluded, Unbounded},
    sync::atomic::Ordering,
};
use uuid::Uuid;

pub(super) fn runtime(hop: &Value) -> Result<&str> {
    let name = hop["runtime"]
        .as_str()
        .or_else(|| hop["harness"].as_str())
        .context("missing provider")?;
    let name = if name == "claude-code" {
        "claude"
    } else {
        name
    };
    ensure!(RUNTIMES.contains(&name), "unknown runtime");
    Ok(name)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    pub id: String,
    runtime: String,
    pub revision: Option<u64>,
    #[serde(default)]
    activate: bool,
    #[serde(default)]
    pub synthetic_refresh: bool,
}

impl Grant {
    pub(super) fn select(body: &Value, runtime: &str) -> Result<Option<Self>> {
        let items = &body["subscriptions"];
        if items.is_null() {
            return Ok(None);
        }
        let items = items.as_array().context("invalid subscription list")?;
        let mut selected = None;
        for item in items {
            let grant: Self = serde_json::from_value(item.clone())
                .map_err(|_| anyhow::anyhow!("synthetic subscription metadata only"))?;
            ensure!(
                label(&grant.id) && RUNTIMES.contains(&grant.runtime.as_str()),
                "invalid subscription"
            );
            ensure!(
                !grant.synthetic_refresh || grant.runtime == "codex",
                "unsupported synthetic refresh"
            );
            if grant.runtime == runtime {
                ensure!(selected.is_none(), "ambiguous subscription");
                selected = Some(grant);
            }
        }
        Ok(selected)
    }
}

impl Accounts {
    /// Only the hop being admitted can exchange an automatic candidate.
    /// Recheck the registry after the await, including capacity and revision.
    pub async fn activate(&self, hub: &Hub, attempt: &Value, hop: &Value) -> Result<Lease> {
        let name = runtime(hop)?;
        let mut grant = Grant::select(attempt, name)?;
        if let Some(expected) = grant.as_ref().filter(|g| g.activate) {
            let reply = hub
                .subscription_activation(name)
                .await
                .map_err(|_| anyhow::anyhow!("subscription activation unavailable"))?;
            ensure!(
                reply["subscription_activated"] == true,
                "subscription activation refused"
            );
            let mut got = Grant::select(&reply, name)?.context("subscription removed")?;
            ensure!(
                !got.activate
                    && got.id == expected.id
                    && expected.revision.is_none_or(|r| got.revision == Some(r)),
                "subscription changed during activation"
            );
            got.synthetic_refresh |= expected.synthetic_refresh;
            grant = Some(got);
        }
        self.access(false, |reg| {
            self.admit(reg, attempt, hop, grant.as_ref(), Utc::now().timestamp())
        })
    }
}

// The most recent report for a profile is distinct from the windows that
// enforce each login's limits. A plan must never exhaust the operator.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Projection {
    pub subscription: String,
    owner: Uuid,
    pub window: Value,
}

impl Registry {
    pub(super) fn project(&self, entry: &Entry, runtime: &str, now: i64) -> Value {
        let mut row = entry.row(now);
        for (field, reading) in &entry.state.projections {
            let key = Login::new(runtime, &format!("subscription:{}", reading.subscription));
            if self
                .entries
                .get(&key)
                .is_some_and(|plan| plan.state.active && plan.state.id == reading.owner)
                && epoch(&reading.window["resets_at"]).is_none_or(|t| t > now)
            {
                row[field] = reading.window.clone();
            }
        }
        row
    }
}

fn timestamp(time: i64) -> Option<String> {
    Some(DateTime::<Utc>::from_timestamp(time, 0)?.to_rfc3339_opts(SecondsFormat::Secs, true))
}

impl Entry {
    /// Keep a login's own reading. The caller has checked that it is current.
    /// The event never decides whose login it describes.
    pub(super) fn keep_window(
        &mut self,
        event: &Value,
        subscription: Option<&str>,
        attempt: Option<&str>,
        now: i64,
    ) -> Option<(&'static str, Value)> {
        if let Some(plan) = plan_name(&event["plan_type"]) {
            self.account.get_or_insert_with(|| json!({}))["plan"] = json!(plan);
        }
        let field = match event["window_minutes"].as_u64() {
            Some(300) => "five_hour",
            Some(10080) => "weekly",
            None if event["scope"] == "model" => "model_weekly",
            _ => return None,
        };
        let mut row = window(event, subscription, now)?;
        row["reported_at"] = json!(timestamp(now)?);
        if subscription.is_some()
            && let Some(attempt) = attempt
        {
            row["attempt_id"] = json!(attempt);
        }
        self.state.windows.insert(field.into(), row.clone());
        self.state.projections.remove(field);
        Some((field, row))
    }
}

impl Lease {
    pub(super) fn record_window(&self, reg: &mut Registry, event: &Value, now: i64) {
        let Some(entry) = reg.entries.get_mut(&self.login).filter(|e| self.matches(e)) else {
            return;
        };
        let Some((field, row)) = entry.keep_window(
            event,
            self.subscription.as_deref(),
            self.attempt.as_deref(),
            now,
        ) else {
            return;
        };
        if let Some(id) = &self.subscription
            && let Some(binding) = reg.profiles.get(&self.profile)
            && let Some(profile) = reg
                .entries
                .get_mut(&Login::new(&self.login.runtime, binding))
        {
            profile.state.projections.insert(
                field.into(),
                Projection {
                    subscription: id.clone(),
                    owner: self.id,
                    window: row,
                },
            );
        }
    }
}

pub(super) fn valid_window(field: &str, saved: &Value, subscription: Option<&str>) -> bool {
    if !matches!(field, "weekly" | "five_hour" | "model_weekly") {
        return false;
    }
    let Some(mut expected) = window(saved, subscription, i64::MIN) else {
        return false;
    };
    if let Some(when) = epoch(&saved["reported_at"]).and_then(timestamp) {
        expected["reported_at"] = json!(when);
        if subscription.is_some()
            && let Some(id) = saved["attempt_id"].as_str().and_then(|v| segment(v).ok())
        {
            expected["attempt_id"] = json!(id);
        }
    } else {
        // Version 1 snapshots before provenance used a smaller shape.
        let fields = expected.as_object_mut().unwrap();
        if subscription.is_none() {
            fields.remove("subscription_id");
            fields.insert("origin".into(), json!("computer"));
        }
        if fields["status"].is_null() {
            fields.remove("status");
        }
    }
    expected == *saved
}

#[derive(Clone, PartialEq)]
pub(super) struct Pending {
    attempt: String,
    subscription: String,
    revision: u64,
    owner: Uuid,
    generation: u64,
}

impl Pending {
    fn current(&self, entry: &Entry) -> bool {
        entry.state.id == self.owner
            && entry.state.generation == self.generation
            && entry.state.revision == self.revision
            && entry.state.active
    }

    async fn send(&self, accounts: &Accounts, hub: &Hub) -> Result<()> {
        let key = format!("subscription:{}:{}", self.attempt, self.subscription);
        let body = json!({"attempt":self.attempt, "subscription":self.subscription,
            "revision":self.revision, "synthetic_refresh":true});
        let reply = match hub
            .post("runner-model-subscription-refresh", &body, &key)
            .await
        {
            Ok(reply) => reply,
            Err(err) if terminal(&err) => json!({"stored":false}),
            Err(_) => return Ok(()),
        };
        let login = Login::new("codex", &format!("subscription:{}", self.subscription));
        accounts.access(true, |reg| {
            if let Some(entry) = reg.entries.get_mut(&login)
                && entry.pending.as_ref() == Some(self)
                && self.current(entry)
            {
                entry.pending = None;
                // A stored rotation keeps the same identity, usage and occupied
                // capacity. The old revision can no longer publish observations.
                if reply["stored"] == true
                    && let Some(next) = reply["revision"].as_u64()
                    && next > self.revision
                {
                    entry.state.revision = next;
                }
            }
            Ok(())
        })
    }
}

impl Lease {
    /// Release before awaiting the loopback hub. A retryable failure leaves
    /// the latest proposal in memory for the supervisor's next poll.
    pub async fn finish(self, hub: &Hub, attempt: &str) -> Result<()> {
        if !self.synthetic_refresh {
            return Ok(());
        }
        ensure!(
            self.attempt.as_deref().is_none_or(|id| id == attempt),
            "wrong refresh attempt"
        );
        let update = Pending {
            attempt: segment(attempt)?.to_owned(),
            subscription: self.subscription.clone().context("missing subscription")?,
            revision: self.revision,
            owner: self.id,
            generation: self.generation.load(Ordering::Relaxed),
        };
        let accounts = self.accounts.clone();
        // Reserve the sender before publishing. Otherwise a poll could finish
        // sending this proposal before this turn acquires the sender.
        let sending = accounts.poll.try_lock().ok();
        let staged = accounts.access(false, |reg| {
            let Some(entry) = reg.entries.get_mut(&self.login).filter(|e| self.matches(e)) else {
                return Ok(false);
            };
            entry.pending = Some(update.clone());
            Ok(true)
        })?;
        drop(self);
        if staged && let Some(_sending) = sending {
            update.send(&accounts, hub).await?;
        }
        Ok(())
    }
}

fn terminal(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(|r| !r.retry())
}

#[derive(Default)]
pub(super) struct RefreshPoll {
    report: Option<(String, Value)>,
    after: Option<Login>,
}

impl RefreshPoll {
    fn next_proposal(&mut self, reg: &Registry) -> Option<Pending> {
        fn pending((login, entry): (&Login, &Entry)) -> Option<(Login, Pending)> {
            let proposal = entry.pending.as_ref().filter(|p| p.current(entry))?;
            Some((login.clone(), proposal.clone()))
        }
        let (login, proposal) = self
            .after
            .as_ref()
            .and_then(|last| {
                reg.entries
                    .range((Excluded(last), Unbounded))
                    .find_map(pending)
            })
            .or_else(|| reg.entries.iter().find_map(pending))?;
        // Advance even on timeout or cancellation. Keep the one-send budget
        // per poll so usage reporting also gets a turn during an outage.
        self.after = Some(login);
        Some(proposal)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    id: String,
    profile: Option<String>,
    runtime: String,
    subscription: Option<String>,
    /// Ask the loopback stand-in for the provider instead of reporting the
    /// week that turns already recorded.
    #[serde(default)]
    synthetic_read: bool,
}

/// The stand-in's account and usage answer. Provider replies are not accepted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    synthetic: bool,
    status: Value,
    #[serde(default)]
    limits: Vec<Value>,
}

impl Work {
    fn isolated(&self, reg: &Registry) -> bool {
        self.runtime == "codex"
            && self.subscription.is_none()
            && self
                .profile
                .as_ref()
                .and_then(|name| reg.profiles.get(name))
                .is_some_and(|binding| !binding.is_empty())
    }

    /// One read of an isolated Codex profile. The login is noted before the
    /// request leaves. An answer that a sign-in or sign-out has overtaken is
    /// neither kept nor reported.
    async fn read(&self, accounts: &Accounts, hub: &Hub) -> Result<Value> {
        let profile = self.profile.as_deref().unwrap_or_default();
        ensure!(
            (profile.is_empty() || label(profile))
                && RUNTIMES.contains(&self.runtime.as_str())
                && self.subscription.as_deref().is_none_or(label),
            "invalid refresh target"
        );
        let mut report =
            json!({"profile":self.profile, "runtime":self.runtime, "state":"unavailable"});
        if let Some(id) = &self.subscription {
            report["subscription"] = json!(id);
        }
        if !accounts.access(false, |reg| Ok(self.isolated(reg)))? {
            return Ok(report);
        }
        let Ok(reading) = accounts.start_reading(profile, &self.runtime) else {
            return Ok(report);
        };
        report["state"] = json!("failed");
        let request = json!({"synthetic":true, "profile":profile, "runtime":self.runtime});
        // The hub client bounds this wait, so a silent stand-in cannot hold
        // the refresh slot for long.
        let answer = hub
            .post("runner-synthetic-account-reads", &request, "")
            .await;
        let Some(answer) = answer
            .ok()
            .and_then(|reply| serde_json::from_value::<Answer>(reply).ok())
            .filter(|answer| answer.synthetic)
        else {
            return Ok(report);
        };
        let now = Utc::now().timestamp();
        let kept = reading.settle(&answer.status, &answer.limits, now);
        if !matches!(kept, Ok(Some(true))) {
            return Ok(report);
        }
        // Report this answer's own week, never one recorded earlier.
        let mut weeks = answer
            .limits
            .iter()
            .filter(|event| event["kind"] == "rate_limits" && event["window_minutes"] == 10080);
        let (Some(event), None) = (weeks.next(), weeks.next()) else {
            report["state"] = json!("unavailable");
            return Ok(report);
        };
        if let Some(mut week) = window(event, None, now) {
            week["reported_at"] = json!(timestamp(now));
            self.week(&mut report, &week, now);
        }
        Ok(report)
    }

    fn report(&self, reg: &Registry, now: i64) -> Result<Value> {
        let profile = self.profile.as_deref().unwrap_or_default();
        ensure!(
            (profile.is_empty() || label(profile)) && RUNTIMES.contains(&self.runtime.as_str()),
            "invalid refresh target"
        );
        let mut report =
            json!({"profile":self.profile, "runtime":self.runtime, "state":"unavailable"});
        let binding = if let Some(id) = &self.subscription {
            ensure!(label(id), "invalid refresh subscription");
            report["subscription"] = json!(id);
            if self.runtime != "claude" {
                return Ok(report);
            }
            format!("subscription:{id}")
        } else if self.runtime == "codex"
            && !profile.is_empty()
            && let Some(binding) = reg.profiles.get(profile).filter(|b| !b.is_empty())
        {
            binding.clone()
        } else {
            return Ok(report);
        };
        let login = Login::new(&self.runtime, &binding);
        let Some(entry) = reg
            .entries
            .get(&login)
            .filter(|entry| entry.status(now) == "ready")
        else {
            return Ok(report);
        };
        let Some(week) = entry.state.windows.get("weekly") else {
            return Ok(report);
        };
        self.week(&mut report, week, now);
        Ok(report)
    }

    fn week(&self, report: &mut Value, week: &Value, now: i64) {
        report["state"] = json!("failed");
        let Some(used) = week["used_percent"]
            .as_f64()
            .filter(|v| (0.0..=100.0).contains(v))
        else {
            return;
        };
        if !epoch(&week["resets_at"]).is_some_and(|t| t > now && t <= now.saturating_add(8 * 86400))
        {
            return;
        }
        report["state"] = json!("succeeded");
        let mut reading =
            json!({"used_percent":week["used_percent"], "resets_at":week["resets_at"]});
        if self.subscription.is_some() {
            report["plan"] = reading;
        } else {
            reading["reported_at"] = week["reported_at"].clone();
            reading["status"] = if used >= 100.0 {
                json!("rejected")
            } else {
                Value::Null
            };
            report["weekly"] = reading;
        }
    }
}

impl Accounts {
    /// Single-flight polling. A drain can flush a pending report with ask=false.
    /// Work reads synthetic observations only, never a provider or a home. A
    /// `synthetic_read` asks the loopback hub in place of the provider.
    pub async fn poll_refreshes(&self, hub: &Hub, ask: bool) -> Result<()> {
        let Ok(mut poll) = self.poll.try_lock() else {
            return Ok(());
        };
        let (enabled, proposal) = self.access(false, |reg| {
            let enabled = reg.profiles.values().any(|v| !v.is_empty())
                || reg.entries.values().any(|e| e.configured_active.is_some());
            Ok((enabled, poll.next_proposal(reg)))
        })?;
        if let Some(proposal) = proposal {
            proposal.send(self, hub).await?;
        }
        if poll.report.is_none() && enabled && ask {
            let response = hub.get("runner-subscription-refreshes").await?;
            let Some(item) = response["refreshes"].as_array().and_then(|a| a.first()) else {
                return Ok(());
            };
            let work: Work = serde_json::from_value(item.clone())
                .map_err(|_| anyhow::anyhow!("invalid synthetic refresh request"))?;
            segment(&work.id)?;
            let body = if work.synthetic_read {
                work.read(self, hub).await?
            } else {
                self.access(false, |reg| work.report(reg, Utc::now().timestamp()))?
            };
            poll.report = Some((work.id, body));
        }
        if let Some((id, report)) = &poll.report {
            let path = format!("runner-subscription-refreshes/{id}/report");
            if let Err(error) = hub.post(&path, report, &format!("usage:{id}")).await
                && !error
                    .downcast_ref::<Refusal>()
                    .is_some_and(|r| matches!(r.status, 404 | 409 | 422))
            {
                return Err(error);
            }
            poll.report = None;
        }
        Ok(())
    }
}
