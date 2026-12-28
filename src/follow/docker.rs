//! A synthetic sidecar shares the configured loopback hub. Only an observed
//! change of containers survives a restart. A pull alone is a temporary gate.
use crate::{
    hub::{Hub, Refusal},
    state,
};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::PathBuf};

pub(super) enum Reply {
    Status(Value),
    Missing,
    Offline,
    Refused(u16),
}

impl Reply {
    fn body(&self) -> &Value {
        match self {
            Self::Status(body) => body,
            _ => &Value::Null,
        }
    }

    fn state(&self) -> &str {
        self.body()["state"].as_str().unwrap_or_default()
    }

    fn target(&self) -> &str {
        self.body()["to"]
            .as_str()
            .filter(|tag| tag.len() <= 100)
            .unwrap_or_default()
    }

    fn message(&self) -> String {
        self.body()["message"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(180)
            .collect()
    }

    fn problem(&self) -> String {
        match self {
            Self::Missing => "no synthetic updater configured".into(),
            Self::Offline => "the updater did not answer".into(),
            Self::Refused(code) => format!("the updater answered {code}"),
            Self::Status(_) => "no matching outcome yet".into(),
        }
    }

    pub(super) fn outcome(
        &self,
        target: &str,
        release: &str,
        free: Option<u64>,
    ) -> Option<(&'static str, String)> {
        let body = match self {
            Self::Missing => return Some(("blocked", self.problem())),
            Self::Status(body) => body,
            _ => return Some(("failed", self.problem())),
        };
        if self.target().trim_start_matches('v') != target.trim_start_matches('v') {
            return None;
        }
        match self.state() {
            "pulling" => Some(("updating", String::new())),
            "healthy" => Some((
                "failed",
                format!("updated to {target}, but still reporting {release}"),
            )),
            "failed" | "rolled_back" => {
                let state = if self.state() == "failed" {
                    "failed"
                } else {
                    "rolled_back"
                };
                let message = self.message();
                let lower = message.to_lowercase();
                let disk = [
                    "no space left",
                    "enospc",
                    "disk full",
                    "not enough disk space",
                ]
                .iter()
                .any(|term| lower.contains(term));
                let baseline = body["disk_free"].as_u64();
                if disk && free.zip(baseline).is_some_and(|(now, was)| now > was) {
                    return None;
                }
                Some((state, message))
            }
            _ => None,
        }
    }
}

pub(super) struct Sidecar {
    pub path: PathBuf,
    pub enabled: bool,
    pub memory: Option<String>,
}

impl Sidecar {
    pub async fn status(&self, hub: &Hub) -> Reply {
        if !self.enabled {
            return Reply::Missing;
        }
        match hub.get("synthetic/update/status").await {
            Ok(body) => Reply::Status(body),
            Err(error) => match error.downcast_ref::<Refusal>() {
                Some(refusal) if refusal.status != 0 => Reply::Refused(refusal.status),
                _ => Reply::Offline,
            },
        }
    }

    fn saved(&self) -> Result<Option<String>, ()> {
        match self.path.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(meta) if meta.is_file() && meta.len() <= 4096 => (),
            _ => return Err(()),
        }
        let saved = state::read::<Value>(&self.path).map_err(|_| ())?;
        saved["to"]
            .as_str()
            .filter(|tag| !tag.is_empty() && tag.len() <= 100)
            .map(|tag| Some(tag.to_owned()))
            .ok_or(())
    }

    /// A late observation may add a hold but cannot acknowledge one.
    pub fn hold(&mut self, reply: &Reply, stale: bool) -> Option<String> {
        let changing = matches!(reply.state(), "restarting" | "uncertain");
        let saved = self.saved();
        if changing && (!stale || (self.memory.is_none() && matches!(saved, Ok(None)))) {
            self.memory = Some(reply.target().into());
        }
        let held = match self.memory.as_deref() {
            Some(tag) => tag,
            None => match &saved {
                Ok(Some(tag)) => tag,
                Ok(None) => return None,
                Err(()) => return Some("the saved Docker hold cannot be read".into()),
            },
        };
        if !stale
            && !held.is_empty()
            && held == reply.target()
            && matches!(reply.state(), "failed" | "rolled_back" | "healthy")
        {
            match fs::remove_file(&self.path) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Some("could not remove the settled Docker hold".into());
                }
                _ => {
                    self.memory = None;
                    return None;
                }
            }
        }
        let mut reason = if changing {
            reply.message()
        } else {
            format!("holding work for {held}: {}", reply.problem())
        };
        if self.memory.is_some()
            && saved.as_ref().ok().and_then(|v| v.as_deref()) != Some(held)
            && state::write(&self.path, &json!({"to":held})).is_err()
        {
            reason.push_str(" (could not save this hold, a restart may lose it)");
        }
        Some(reason)
    }
}
