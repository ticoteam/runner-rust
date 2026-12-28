//! Read profile changes during a run without trusting a half-written file.
use super::{accounts_mut, folders};
use crate::{accounts::Accounts, state::Config};
use anyhow::Result;
use serde_json::Value;

pub struct Reload {
    pub config: Config,
    /// The file was readable, belongs to this hub and names a usable default.
    /// Login work edits the file, so it must wait while this is false.
    pub fresh: bool,
}

/// Pass the configuration from the previous reload. An unusable file returns
/// its last good profile list. Screen consent requires a fresh same-hub read.
pub fn reload(running: &Config) -> Reload {
    read(running).unwrap_or_else(|_| Reload {
        config: Config {
            screen: false,
            ..running.clone()
        },
        fresh: false,
    })
}

fn read(running: &Config) -> Result<Reload> {
    let disk = Config::open(&running.path)?;
    let same = disk.url == running.url;
    let default = disk
        .default_profile
        .clone()
        .filter(|name| name.is_empty() || disk.profiles.contains_key(name));
    let fresh = same && default == disk.default_profile;
    let mut next = running.clone();
    next.screen = fresh && disk.screen;
    next.profiles.clone_from(&disk.profiles);
    // A default edited out by hand falls back to the computer's own login.
    next.default_profile = default;
    if same {
        next.integrations = disk.integrations;
    } else {
        // Another hub's file supplies profile fields only.
        for key in ["bot_profiles", "login_revisions"] {
            let value = disk.integrations.get("accounts").and_then(|a| a.get(key));
            if let Some(value) = value {
                accounts_mut(&mut next.integrations)?[key] = value.clone();
            } else if let Some(fields) = next
                .integrations
                .get_mut("accounts")
                .and_then(Value::as_object_mut)
            {
                fields.remove(key);
            }
        }
        folders::copy(&disk, &mut next)?;
    }
    Accounts::new(&next)?;
    Ok(Reload {
        config: next,
        fresh,
    })
}
