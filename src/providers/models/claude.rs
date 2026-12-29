//! Claude model facts from synthetic probes. The version line decides which
//! named models a computer reports. An `initialize` reply supplies the
//! account's own list. This module never starts a process: the caller passes
//! what a probe printed and a closure that produces the reply when it is due.
use super::{Value, json, listed_models, string};
use anyhow::{Result, ensure};
use regex::Regex;
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::LazyLock,
    time::{Duration, Instant},
};

pub type Release = [u64; 3];

const REQUEST: &str = "tico-models";
const REFRESH: Duration = Duration::from_secs(60 * 60);
const VERSION_CHARS: usize = 100;

const ANY: Release = [0; 3];
const fn since(patch: u64) -> Release {
    [2, 1, patch]
}

// Model ids and minimum releases are the facts recorded at the pinned
// reference, which credits T3 Code's model manifest (MIT, Copyright (c) 2026
// T3 Tools Inc.) for all but the two 5.6 rows. See docs/claude_models.md.
const NAMED: [(&str, Release); 16] = [
    ("claude-opus-5-6", since(354)),
    ("claude-sonnet-5-6", since(354)),
    ("claude-opus-5-5", since(280)),
    ("claude-sonnet-5-5", since(284)),
    ("claude-fable-5-2", since(321)),
    ("claude-fable-5-1", since(257)),
    ("claude-fable-5", since(169)),
    ("claude-opus-5", since(219)),
    ("claude-opus-4-8", since(154)),
    ("claude-opus-4-7", since(111)),
    ("claude-opus-4-6", ANY),
    ("claude-opus-4-5", ANY),
    ("claude-sonnet-5", ANY),
    ("claude-sonnet-4-6", ANY),
    ("claude-haiku-5-5", since(293)),
    ("claude-haiku-4-5", ANY),
];

/// The release on Claude Code's own version line. A wrapper's number is not
/// evidence about Claude Code, so it reads as unknown.
pub fn own_version(output: &str) -> Option<Release> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:^|\s)([0-9]+)\.([0-9]+)\.([0-9]+)",
            r"(?:-[a-z0-9.-]+)?(?:\+[a-z0-9.-]+)?[ \t]+\(Claude Code\)"
        ))
        .unwrap()
    });
    let (_, parts) = LINE.captures(output)?.extract::<3>();
    let mut release = ANY;
    for (number, digits) in release.iter_mut().zip(parts) {
        *number = digits.parse().ok()?;
    }
    Some(release)
}

/// Named models this version can run. An unknown version hides nothing,
/// because a turn on an unsupported model is refused with its own advice.
pub fn available(version: &str) -> Vec<&'static str> {
    let installed = own_version(version);
    NAMED
        .iter()
        .filter(|(_, minimum)| installed.is_none_or(|v| v >= *minimum))
        .map(|(slug, _)| *slug)
        .collect()
}

/// Drop a release date only when the undated id is a named model.
pub(super) fn undated(slug: &str) -> &str {
    slug.rsplit_once('-')
        .filter(|(base, date)| {
            date.len() == 8
                && date.bytes().all(|b| b.is_ascii_digit())
                && NAMED.iter().any(|(name, _)| name == base)
        })
        .map_or(slug, |(base, _)| base)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SignIn {
    Ready,
    Missing,
    Rejected,
    Failed,
    Unknown,
}

/// What `--version` printed.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionOutput {
    pub success: bool,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
}

impl VersionOutput {
    fn line(&self) -> String {
        if !self.success {
            return String::new();
        }
        let text = if self.stdout.trim().is_empty() {
            &self.stderr
        } else {
            &self.stdout
        };
        let first = text.trim().lines().next().unwrap_or_default();
        first.chars().take(VERSION_CHARS).collect()
    }
}

/// Synthetic observations for one login. `executable` is a label, never a
/// path to run.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub synthetic: bool,
    pub executable: Option<String>,
    #[serde(default)]
    pub version: VersionOutput,
    pub sign_in: SignIn,
    /// An app key signs the turns in, so this login's list would be wrong.
    #[serde(default)]
    pub turn_key: bool,
    /// Managed settings may hold hooks that a probe cannot turn off.
    #[serde(default)]
    pub managed: bool,
}

/// Lines printed after `initialize`, and the exit code. No code is a timeout.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub lines: Vec<String>,
    pub exit: Option<i32>,
}

impl Reply {
    /// None unless the first matching answer lists models and the exit is
    /// clean. A list over the shared catalog limit is not cut to fit.
    pub fn models(&self) -> Option<Vec<Value>> {
        if self.exit != Some(0) {
            return None;
        }
        let answer = self
            .lines
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|frame| {
                frame["type"] == "control_response"
                    && string(&frame["response"]["request_id"]) == REQUEST
            })?;
        listed_models("claude", &answer["response"]["response"])
            .ok()
            .filter(|rows| !rows.is_empty())
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    executable: String,
    login: String,
    version: String,
}

struct Kept {
    asked: Instant,
    rows: Vec<Value>,
}

/// Each supervisor owns one. A failed or empty reply keeps the last list for
/// the same login and version, and still waits for the next hour.
#[derive(Default)]
pub struct Discovery {
    kept: HashMap<Key, Kept>,
}

impl Discovery {
    /// `version`, `models` and, when known, `listed_models` for a runtime
    /// row. `login` is empty for the computer's own sign-in.
    pub fn observe(
        &mut self,
        login: &str,
        probe: &Probe,
        now: Instant,
        ask: impl FnOnce() -> Option<Reply>,
    ) -> Result<Value> {
        ensure!(probe.synthetic, "expected a synthetic Claude probe");
        if probe.sign_in == SignIn::Missing {
            self.forget(login);
        }
        let version = match probe.executable {
            Some(_) => probe.version.line(),
            None => String::new(),
        };
        let mut fields = json!({"version":version,"models":available(&version)});
        if let Some(executable) = &probe.executable
            && probe.sign_in == SignIn::Ready
            && !probe.turn_key
        {
            let key = Key {
                executable: executable.clone(),
                login: login.to_owned(),
                version,
            };
            let rows = self.list(key, now, || if probe.managed { None } else { ask() });
            if !rows.is_empty() {
                fields["listed_models"] = json!(rows);
            }
        }
        Ok(fields)
    }

    fn list(&mut self, key: Key, now: Instant, ask: impl FnOnce() -> Option<Reply>) -> &[Value] {
        let due = self
            .kept
            .get(&key)
            .is_none_or(|kept| now.saturating_duration_since(kept.asked) >= REFRESH);
        let kept = self.kept.entry(key).or_insert_with(|| Kept {
            asked: now,
            rows: Vec::new(),
        });
        if due {
            kept.asked = now;
            if let Some(rows) = ask().and_then(|reply| reply.models()) {
                kept.rows = rows;
            }
        }
        &kept.rows
    }

    /// The next sign-in may be another account, so it is asked at once.
    pub fn forget(&mut self, login: &str) {
        self.kept.retain(|key, _| key.login != login);
    }
}

/// Which list fields the hub accepts. Both start off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accepts {
    models: bool,
    legacy: bool,
}

impl Accepts {
    /// Pass None when the hub did not answer, which keeps the last answer.
    pub fn update(&mut self, features: Option<&Value>) {
        if let Some(features) = features {
            self.models = features["readiness_listed_models"] == true;
            self.legacy = features["readiness_listed_legacy"] == true;
        }
    }

    /// Remove lists the hub would refuse from every runtime row. A list with
    /// a legacy model goes whole: without the mark it would look current.
    pub fn filter(self, runtimes: &mut Value) {
        for row in runtimes
            .as_object_mut()
            .into_iter()
            .flat_map(|rows| rows.values_mut())
        {
            let marked = super::list(&row["listed_models"])
                .iter()
                .any(|model| model.get("legacy").is_some());
            if (!self.models || (marked && !self.legacy))
                && let Some(fields) = row.as_object_mut()
            {
                fields.remove("listed_models");
            }
        }
    }
}
