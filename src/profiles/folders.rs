//! Folder labels and ownership. A profile normally uses `profiles/<name>`
//! beside its registration. A label elsewhere belongs to a person. It is kept
//! as text and never opened.
use super::segment;
use crate::state::Config;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

const KEY: &str = "profile_folders";
const PARENT: &str = "profiles";

pub(super) type Labels = BTreeMap<String, String>;

pub(super) fn own(name: &str) -> String {
    format!("{PARENT}/{name}")
}

/// Accept a relative label outside the runner's own profile folder.
pub(super) fn foreign(label: &str) -> Result<&str> {
    let mut parts = label.split('/');
    let first = segment(parts.next().unwrap_or_default());
    ensure!(
        first.is_ok_and(|part| !part.eq_ignore_ascii_case(PARENT))
            && parts.all(|part| segment(part).is_ok()),
        "expected virtual profile directory"
    );
    Ok(label)
}

/// Remove the labels from the in-memory settings of a raw registration.
pub(super) fn take(raw: &mut Value) -> Result<Labels> {
    let saved = raw
        .get_mut("integrations")
        .and_then(Value::as_object_mut)
        .and_then(|fields| fields.remove(KEY));
    let labels: Labels = match saved {
        Some(value) => serde_json::from_value(value).context("invalid profile folders")?,
        None => Labels::new(),
    };
    for label in labels.values() {
        foreign(label)?;
    }
    Ok(labels)
}

/// Keep foreign labels beside the other integration settings while loaded.
pub(super) fn put(raw: &mut Value, labels: Labels) -> Result<()> {
    if labels.is_empty() {
        return Ok(());
    }
    for name in labels.keys() {
        ensure!(
            raw.get("profiles").is_some_and(|p| p.get(name).is_some()),
            "folder for an unknown profile"
        );
    }
    set(&mut raw["integrations"], json!(labels))
}

fn set(integrations: &mut Value, labels: Value) -> Result<()> {
    ensure!(
        integrations.is_null() || integrations.is_object(),
        "invalid integrations"
    );
    integrations[KEY] = labels;
    Ok(())
}

fn label<'a>(config: &'a Config, name: &str) -> Option<&'a str> {
    config.integrations.get(KEY)?.get(name)?.as_str()
}

/// The folder label to show for a profile.
pub fn folder(config: &Config, name: &str) -> String {
    label(config, name).map_or_else(|| own(name), str::to_owned)
}

/// Forget a foreign label. Returns whether there was one.
pub(super) fn forget(config: &mut Config, name: &str) -> bool {
    config
        .integrations
        .get_mut(KEY)
        .and_then(Value::as_object_mut)
        .is_some_and(|labels| labels.remove(name).is_some())
}

/// Copy the labels when only profile fields come from a newer registration.
pub(super) fn copy(from: &Config, to: &mut Config) -> Result<()> {
    if let Some(labels) = from.integrations.get(KEY) {
        set(&mut to.integrations, labels.clone())?;
    } else if let Some(fields) = to.integrations.as_object_mut() {
        fields.remove(KEY);
    }
    Ok(())
}

/// The real folder this runner may delete. The root is already canonical, so
/// a link, a differently cased name or a missing folder never matches.
pub(super) fn made(config: &Config, name: &str) -> Option<PathBuf> {
    let profile = config.profiles.get(name)?;
    if profile.share_operator || label(config, name).is_some() {
        return None;
    }
    let path = config.root().join(PARENT).join(name);
    let real = path.canonicalize().ok()?;
    (real == path && real.is_dir()).then_some(path)
}
