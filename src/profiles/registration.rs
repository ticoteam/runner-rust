//! Disk compatibility for virtual profiles. Directory labels are data only.
use super::{Accounts, Config, accounts_mut, folders, segment};
use crate::state;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Keep profile fields where registration readers expect them. The in-memory
/// account settings remain the single source of truth for local assignments.
pub(crate) fn save(config: &Config) -> Result<()> {
    ensure!(config.synthetic, "expected synthetic configuration");
    let mut raw = serde_json::to_value(config)?;
    let labels = folders::take(&mut raw)?;
    for name in config.profiles.keys() {
        segment(name)?;
        raw["profiles"][name]["dir"] = match labels.get(name) {
            Some(label) => json!(label),
            None => json!(folders::own(name)),
        };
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
pub(super) fn edit(
    config: &mut Config,
    apply: impl FnOnce(&mut Config) -> Result<()>,
) -> Result<()> {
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
        // Adding over a foreign folder moves the profile to its own folder.
        // The logins stayed in the old one.
        if folders::forget(next, name) {
            retire(next, name)?;
            if let Some(profile) = next.profiles.get_mut(name) {
                profile.runtimes.clear();
            }
        }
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

/// Advance every login of a binding that is going away. A later profile with
/// the same name then cannot take over its saved windows and holds.
pub(super) fn retire(config: &mut Config, binding: &str) -> Result<()> {
    let mut runtimes: BTreeSet<String> = config
        .profiles
        .get(binding)
        .into_iter()
        .flat_map(|profile| profile.runtimes.keys().cloned())
        .collect();
    let accounts = accounts_mut(&mut config.integrations)?;
    let saved = &accounts["login_revisions"];
    ensure!(
        saved.is_null() || saved.is_object(),
        "invalid login revisions"
    );
    let saved = &saved[binding];
    ensure!(
        saved.is_null() || saved.is_object(),
        "invalid login revisions"
    );
    if let Some(saved) = saved.as_object() {
        runtimes.extend(saved.keys().cloned());
    }
    for runtime in runtimes {
        let revision = &mut accounts["login_revisions"][binding][runtime.as_str()];
        // A spent counter must not make a profile impossible to remove.
        *revision = json!(revision.as_u64().unwrap_or_default().saturating_add(1));
    }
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
