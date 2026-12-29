//! Release constraints in the manifest are strict. Output reported by a CLI
//! can include a label, build metadata, or a prerelease suffix.
use super::Harness;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::Deserialize;

pub fn version_key(version: &str) -> Vec<u64> {
    version
        .split(['+', '-'])
        .next()
        .unwrap_or_default()
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect()
}

pub fn newer(candidate: &str, installed: &str) -> bool {
    !installed.is_empty() && version_key(candidate) > version_key(installed)
}

type Triple = [u64; 3];

fn release(s: &str) -> Option<Triple> {
    let mut parts = s.split('.');
    let mut key = [0; 3];
    for field in &mut key {
        let word = parts.next()?;
        if !word.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *field = word.parse().ok()?;
    }
    parts.next().is_none().then_some(key)
}

#[derive(Debug)]
struct Exclusion {
    label: String,
    comparisons: Vec<(String, Triple)>,
}

impl Exclusion {
    fn parse(text: String) -> Result<Self> {
        let words = text.split_whitespace().collect::<Vec<_>>();
        ensure!(
            !words.is_empty(),
            "version.broken cannot contain an empty range"
        );
        let mut comparisons = Vec::new();
        for word in &words {
            let start = word
                .find(|c: char| c.is_ascii_digit())
                .context("invalid version.broken")?;
            let (op, value) = word.split_at(start);
            ensure!(
                matches!(op, "" | "=" | "<" | ">" | "<=" | ">="),
                "invalid version.broken operator"
            );
            comparisons.push((
                op.to_owned(),
                release(value).context("invalid version.broken release")?,
            ));
        }
        Ok(Self {
            label: words.join(" "),
            comparisons,
        })
    }

    fn excludes(&self, key: &[u64]) -> bool {
        !key.is_empty()
            && self.comparisons.iter().all(|(op, value)| {
                let target = value.as_slice();
                match op.as_str() {
                    "<" => key < target,
                    ">" => key > target,
                    "<=" => key <= target,
                    ">=" => key >= target,
                    _ => key == target,
                }
            })
    }
}

pub(super) fn capture(pattern: &str) -> Result<Regex> {
    let regex = Regex::new(pattern)?;
    ensure!(
        regex.captures_len() == 2,
        "expected exactly one capture group"
    );
    Ok(regex)
}

#[derive(Deserialize, Default)]
pub(super) struct Rules {
    args: Option<Vec<String>>,
    pattern: Option<String>,
    minimum: Option<String>,
    #[serde(default)]
    broken: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(try_from = "Rules")]
pub struct Versions {
    pub args: Vec<String>,
    pattern: Regex,
    minimum: Option<(String, Triple)>,
    exclusions: Vec<Exclusion>,
}

impl TryFrom<Rules> for Versions {
    type Error = anyhow::Error;

    fn try_from(rules: Rules) -> Result<Self> {
        let args = rules.args.unwrap_or_else(|| vec!["--version".into()]);
        ensure!(
            args.iter().all(|arg| !arg.is_empty()),
            "empty version.args entry"
        );
        let pattern = capture(rules.pattern.as_deref().unwrap_or(r"(\d+\.\d+\.\d+)"))
            .context("invalid version.pattern")?;
        let minimum = match rules.minimum.filter(|v| !v.is_empty()) {
            Some(text) => {
                let key = release(&text).context("invalid version.minimum")?;
                Some((text, key))
            }
            None => None,
        };
        let exclusions = rules
            .broken
            .into_iter()
            .map(Exclusion::parse)
            .collect::<Result<_>>()?;
        Ok(Self {
            args,
            pattern,
            minimum,
            exclusions,
        })
    }
}

impl Default for Versions {
    fn default() -> Self {
        Rules::default()
            .try_into()
            .expect("valid default version pattern")
    }
}

impl Versions {
    pub fn broken(&self) -> Vec<&str> {
        self.exclusions
            .iter()
            .map(|rule| rule.label.as_str())
            .collect()
    }

    fn too_old(&self, key: &[u64]) -> Option<&str> {
        self.minimum
            .as_ref()
            .filter(|(_, min)| !key.is_empty() && key < min.as_slice())
            .map(|(text, _)| text.as_str())
    }

    fn ban(&self, key: &[u64]) -> Option<&str> {
        self.exclusions
            .iter()
            .find(|rule| rule.excludes(key))
            .map(|rule| rule.label.as_str())
    }

    /// Select the newest plain, compatible release strictly below a bad tip.
    pub fn newest_allowed<'a>(&self, listed: &'a [String], newest: &str) -> Option<&'a str> {
        let ceiling = version_key(newest);
        listed
            .iter()
            .filter_map(|v| release(v).map(|key| (key, v.as_str())))
            .filter(|(key, _)| {
                key.as_slice() < ceiling.as_slice()
                    && self.too_old(key).is_none()
                    && self.ban(key).is_none()
            })
            .max_by_key(|(key, _)| *key)
            .map(|(_, v)| v)
    }
}

impl Harness {
    /// Interpret synthetic process output. The manifest cannot cause a process to run.
    pub fn probe_version<'a>(&self, success: bool, output: &'a str) -> Option<&'a str> {
        if !success {
            return None;
        }
        self.version
            .pattern
            .captures(output)?
            .get(1)
            .map(|v| v.as_str())
    }

    pub fn compatible(&self, installed: &str) -> bool {
        let key = version_key(installed);
        !key.is_empty() && self.version.too_old(&key).is_none() && self.version.ban(&key).is_none()
    }

    /// Unknown versions have no evidence of a compatibility problem.
    pub fn problem(&self, installed: &str) -> Option<String> {
        let key = version_key(installed);
        if let Some(min) = self.version.too_old(&key) {
            return Some(format!(
                "{} {installed} is older than {min}, the oldest Tico supports; update it",
                self.name
            ));
        }
        self.version.ban(&key).map(|range| {
            format!(
                "{} {installed} is a known-broken release ({range}); update it",
                self.name
            )
        })
    }

    pub fn held(&self, latest: &str, installed: &str) -> Option<String> {
        self.version.ban(&version_key(latest)).map(|range| {
            format!(
                "{} {latest} is a known-broken release ({range}); staying on {installed}",
                self.name
            )
        })
    }
}
