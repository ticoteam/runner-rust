//! Account and usage reads that run beside turns. A read notes the login it
//! started on and keeps nothing once that sign-in has changed. Reads need no
//! turn lease, so a login on hold can still be checked.
use super::{Accounts, Entry, Login, LoginState, label, plan_name};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Wait before retrying an account read that produced no answer.
pub const READ_COOLDOWN: i64 = 600;

/// Project a fixed allowlist from a synthetic sign-in status. Only addresses
/// under example.test are kept. An unrecognized status names no account.
pub(super) fn account(status: &Value) -> Option<Value> {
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
            _ => return None,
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
    Some(account)
}

/// A missing answer is not a sign-out.
fn signed_out(status: &Value) -> bool {
    status["loggedIn"] == false
        || (status["account"].is_null() && status["requiresOpenaiAuth"] == true)
}

fn identity_of(account: &Value) -> [u8; 32] {
    Sha256::digest(json!([account["kind"], account["email"]]).to_string()).into()
}

impl Entry {
    fn next_generation(&self) -> Result<u64> {
        self.state
            .generation
            .checked_add(1)
            .context("generation limit")
    }

    /// Another account on the same login drops what was kept for the last
    /// one. A plan alone names no account to compare with.
    pub(super) fn identify(&mut self, mut account: Value) -> Result<()> {
        let identity = identity_of(&account);
        if self.state.identity.is_some_and(|known| known != identity) {
            self.state = LoginState {
                id: self.state.id,
                generation: self.next_generation()?,
                revision: self.state.revision,
                ..Default::default()
            };
            self.models = None;
            self.pending = None;
            self.read_at = None;
            self.read_tried_at = None;
        } else if account.get("plan").is_none()
            && let Some(plan) = self
                .account
                .as_ref()
                .and_then(|prior| prior.get("plan"))
                .filter(|v| v.is_string())
        {
            account["plan"] = plan.clone();
        }
        self.state.identity = Some(identity);
        self.account = Some(account);
        Ok(())
    }

    /// The next sign-in may be someone else's, so usage and holds go too. A
    /// company plan's reading is not this login's and stays.
    fn sign_out(&mut self) -> Result<()> {
        self.state = LoginState {
            id: self.state.id,
            generation: self.next_generation()?,
            revision: self.state.revision,
            active: false,
            projections: std::mem::take(&mut self.state.projections),
            ..Default::default()
        };
        self.account = None;
        self.models = None;
        self.pending = None;
        self.read_at = None;
        self.read_tried_at = None;
        self.read_in_flight = false;
        Ok(())
    }
}

/// One read in progress on a profile's own login, never on a subscription.
pub struct Reading {
    accounts: Accounts,
    login: Login,
    id: Uuid,
    generation: u64,
    revision: u64,
    identity: Option<[u8; 32]>,
    claimed: bool,
}

impl Drop for Reading {
    fn drop(&mut self) {
        if self.claimed {
            self.claimed = false;
            let _ = self.accounts.access(false, |reg| {
                if let Some(entry) = reg.entries.get_mut(&self.login) {
                    entry.read_in_flight = false;
                }
                Ok(())
            });
        }
    }
}

impl Accounts {
    /// Start a read of `profile`'s login. An empty name is the computer's own.
    /// A login switched off in the configuration has nothing to read.
    pub fn start_reading(&self, profile: &str, runtime: &str) -> Result<Reading> {
        self.access(false, |reg| {
            let binding = reg.profiles.get(profile).context("unknown profile")?;
            let login = Login::new(runtime, binding);
            let entry = reg.entries.get(&login).context("runtime unavailable")?;
            ensure!(entry.source.is_some(), "sign-in unavailable");
            Ok(Reading {
                accounts: self.clone(),
                id: entry.state.id,
                generation: entry.state.generation,
                revision: entry.state.revision,
                identity: entry.state.identity,
                login,
                claimed: false,
            })
        })
    }

    /// Single-flight read reservation with cooldown. A second overlapping
    /// probe or an immediate retry after a failed read returns `Ok(None)`
    /// until `READ_COOLDOWN` elapses or the login signs out.
    pub fn claim_read(&self, profile: &str, runtime: &str, now: i64) -> Result<Option<Reading>> {
        self.access(false, |reg| {
            let binding = reg.profiles.get(profile).context("unknown profile")?;
            let login = Login::new(runtime, binding);
            let entry = reg.entries.get_mut(&login).context("runtime unavailable")?;
            ensure!(entry.source.is_some(), "sign-in unavailable");
            if entry.read_in_flight
                || entry
                    .read_tried_at
                    .is_some_and(|at| now.saturating_sub(at) < READ_COOLDOWN)
            {
                return Ok(None);
            }
            entry.read_in_flight = true;
            entry.read_tried_at = Some(now);
            Ok(Some(Reading {
                accounts: self.clone(),
                id: entry.state.id,
                generation: entry.state.generation,
                revision: entry.state.revision,
                identity: entry.state.identity,
                login,
                claimed: true,
            }))
        })
    }

    /// Timestamp of the last confirmed account read for this login. A turn's
    /// `plan_type` window never counts as an account read.
    pub fn read_checked_at(&self, profile: &str, runtime: &str) -> Result<Option<i64>> {
        self.access(false, |reg| {
            let binding = reg.profiles.get(profile).context("unknown profile")?;
            let login = Login::new(runtime, binding);
            let entry = reg.entries.get(&login).context("runtime unavailable")?;
            Ok(entry.read_at)
        })
    }
}

impl Reading {
    /// Apply the answer in one step and report whether it was kept. A stale
    /// or unrecognized answer changes nothing. It is an error if the account
    /// configuration itself has changed since the read started.
    pub fn finish(self, status: &Value, limits: &[Value], now: i64) -> Result<bool> {
        Ok(self.settle(status, limits, now)?.is_some())
    }

    /// Like `finish`. A kept answer says whether the login is signed in, as
    /// decided under the same lock that checked its freshness.
    pub(super) fn settle(
        mut self,
        status: &Value,
        limits: &[Value],
        now: i64,
    ) -> Result<Option<bool>> {
        let claimed = std::mem::replace(&mut self.claimed, false);
        self.accounts.access(true, |reg| {
            if claimed && let Some(entry) = reg.entries.get_mut(&self.login) {
                entry.read_in_flight = false;
            }
            if let Some(storage) = &self.accounts.storage {
                storage.registered()?;
            }
            let Some(entry) = reg.entries.get_mut(&self.login).filter(|entry| {
                entry.state.id == self.id
                    && entry.state.generation == self.generation
                    && entry.state.revision == self.revision
            }) else {
                return Ok(None);
            };
            // First identification keeps the current generation so turns
            // already using this login can report usage. An overlapping
            // probe can only corroborate the new identity in that case.
            let answer = account(status);
            if self.identity != entry.state.identity
                && answer.as_ref().map(identity_of) != entry.state.identity
            {
                return Ok(None);
            }
            if let Some(account) = answer {
                entry.identify(account)?;
                entry.state.active = true;
                entry.read_at = Some(now);
                for event in limits.iter().filter(|e| e["kind"] == "rate_limits") {
                    entry.keep_window(event, None, None, now);
                }
            } else if signed_out(status) {
                entry.sign_out()?;
            } else {
                return Ok(None);
            }
            Ok(Some(entry.state.active))
        })
    }
}
