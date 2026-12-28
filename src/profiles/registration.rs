//! Disk compatibility for virtual profiles. Directory labels are data only.
use super::{Accounts, Config, accounts_mut, segment};
use crate::state;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// Keep profile fields where registration readers expect them. The in-memory
/// account settings remain the single source of truth for local assignments.
pub(crate) fn save(config: &Config) -> Result<()> {
    ensure!(config.synthetic, "expected synthetic configuration");
    let mut raw = serde_json::to_value(config)?;
    for name in config.profiles.keys() {
        segment(name)?;
        raw["profiles"][name]["dir"] = json!(format!("profiles/{name}"));
    }
    if let Some(assignments) = raw["integrations"]
        .get_mut("accounts")
        .and_then(Value::as_object_mut)
        .and_then(|accounts| accounts.remove("bot_profiles"))
    {
        raw["bot_profiles"] = assignments;
    }
    state::write(&config.path, &raw)
}

/// Read the latest registration before editing. Validation failures leave
/// both the caller's snapshot and its registration unchanged.
fn edit(config: &mut Config, apply: impl FnOnce(&mut Config) -> Result<()>) -> Result<()> {
    let mut next = Config::open(&config.path)?;
    ensure!(next.url == config.url, "registration changed");
    apply(&mut next)?;
    Accounts::new(&next)?;
    save(&next)?;
    *config = next;
    Ok(())
}

pub(crate) fn add(config: &mut Config, name: &str, share_operator: bool) -> Result<()> {
    ensure!(
        name.len() <= 80
            && name.split('-').all(|part| !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())),
        "invalid profile name"
    );
    edit(config, |next| {
        // Adding an existing directory keeps its isolated login markers.
        // The shared binding ignores them until the profile is private again.
        let profile = next.profiles.entry(name.to_owned()).or_default();
        profile.share_operator = share_operator;
        next.default_profile.get_or_insert_with(|| name.to_owned());
        Ok(())
    })
}

pub(super) fn replaced(accounts: &mut Value, binding: &str, runtime: &str) -> Result<()> {
    let revision = &mut accounts["login_revisions"][binding][runtime];
    let previous = revision.as_u64().unwrap_or_default();
    *revision = json!(previous.checked_add(1).context("login revision limit")?);
    Ok(())
}

pub(crate) fn login(config: &mut Config, name: &str, runtime: &str) -> Result<()> {
    ensure!(
        matches!(runtime, "codex" | "claude" | "antigravity" | "pi"),
        "unknown runtime"
    );
    edit(config, |next| {
        Accounts::new(next)?;
        ensure!(
            next.default_profile.as_deref() == Some(name),
            "only the default synthetic profile can sign in"
        );
        let profile = next.profiles.get_mut(name).context("unknown profile")?;
        ensure!(!profile.share_operator, "operator logins are unavailable");
        let accounts = accounts_mut(&mut next.integrations)?;
        replaced(accounts, name, runtime)?;
        profile.runtimes.insert(runtime.to_owned(), true);
        Ok(())
    })
}
