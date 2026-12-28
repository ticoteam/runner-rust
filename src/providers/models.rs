//! Normalize synthetic model discovery replies. No runtime is launched by
//! discovery. An incomplete page set must never replace a complete catalog.
use super::{Runtime, Value, json, list, runtime, string};
use anyhow::{Result, ensure};
use std::collections::{HashMap, HashSet};

const LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Default)]
struct Catalog {
    index: HashMap<String, usize>,
    rows: Vec<Value>,
}

impl Catalog {
    fn add(&mut self, slug: &str, label: &str, legacy: bool) -> Option<&mut Value> {
        if !slug
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            || slug.len() > 80
            || !slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
        {
            return None;
        }
        let entry = self.index.entry(slug.to_owned()).or_insert_with(|| {
            let mut fields =
                json!({"slug":slug,"efforts":[],"default_effort":null,"display_name":null});
            if legacy {
                fields["legacy"] = json!(true);
            }
            self.rows.push(fields);
            self.rows.len() - 1
        });
        let row = &mut self.rows[*entry];
        if !legacy {
            row.as_object_mut().unwrap().remove("legacy");
        }
        let label = label.trim();
        if row["display_name"].is_null()
            && !label.is_empty()
            && label.chars().count() <= 80
            && !label.contains(['\n', '\r'])
        {
            row["display_name"] = json!(label);
        }
        Some(row)
    }

    fn codex(&mut self, source: &Value) -> Result<()> {
        let pages = source
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(source));
        ensure!(
            !pages.is_empty() && pages.len() <= 20,
            "invalid model page count"
        );
        let mut cursors = HashSet::new();
        for (index, page) in pages.iter().enumerate() {
            ensure!(page["data"].is_array(), "missing model page");
            let next = string(&page["nextCursor"]);
            ensure!(
                (index + 1 == pages.len()) == next.is_empty() && cursors.insert(next),
                "incomplete model listing"
            );
            for model in list(&page["data"]) {
                let slug = model["model"]
                    .as_str()
                    .unwrap_or_else(|| string(&model["id"]))
                    .trim();
                if model["hidden"] == true || self.index.contains_key(slug) {
                    continue;
                }
                if let Some(row) = self.add(slug, string(&model["displayName"]), false) {
                    let valid = |v: &str| {
                        !v.is_empty()
                            && v.len() <= 20
                            && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    };
                    let efforts: Vec<_> = list(&model["supportedReasoningEfforts"])
                        .iter()
                        .filter_map(|e| e["reasoningEffort"].as_str())
                        .filter(|v| valid(v))
                        .take(12)
                        .collect();
                    row["efforts"] = json!(efforts);
                    if let Some(level) = model["defaultReasoningEffort"]
                        .as_str()
                        .filter(|v| valid(v))
                    {
                        row["default_effort"] = json!(level);
                    }
                }
            }
        }
        Ok(())
    }

    fn claude(&mut self, source: &Value) {
        let source = source.pointer("/response/response").unwrap_or(source);
        for item in list(&source["models"]) {
            let mut slug = string(&item["resolvedModel"]).trim();
            if let Some((base, suffix)) = slug.rsplit_once('-')
                && suffix.len() == 8
                && suffix.bytes().all(|b| b.is_ascii_digit())
                && matches!(
                    base,
                    "claude-opus-5-6"
                        | "claude-sonnet-5-6"
                        | "claude-opus-5-5"
                        | "claude-sonnet-5-5"
                        | "claude-fable-5-2"
                        | "claude-fable-5-1"
                        | "claude-fable-5"
                        | "claude-opus-5"
                        | "claude-opus-4-8"
                        | "claude-opus-4-7"
                        | "claude-opus-4-6"
                        | "claude-opus-4-5"
                        | "claude-sonnet-5"
                        | "claude-sonnet-4-6"
                        | "claude-haiku-5-5"
                        | "claude-haiku-4-5"
                )
            {
                slug = base;
            }
            if !slug
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-.".contains(&c))
            {
                continue;
            }
            let name = if item["value"] == "default" {
                ""
            } else {
                string(&item["displayName"])
            };
            if let Some(row) = self.add(slug, name, item["overflow"] == true) {
                let levels = row["efforts"].as_array_mut().unwrap();
                for level in list(&item["supportedEffortLevels"]) {
                    if LEVELS[1..].contains(&string(level)) && !levels.contains(level) {
                        levels.push(level.clone());
                    }
                }
            }
        }
    }

    fn antigravity(&mut self, input: &str) {
        for line in input.lines().map(str::trim) {
            let (name, label) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            if !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-.".contains(&c))
            {
                continue;
            }
            let (slug, level) = name
                .rsplit_once('-')
                .filter(|(_, v)| LEVELS.contains(v))
                .unwrap_or((name, ""));
            let label = label.trim();
            let label = label
                .strip_suffix(')')
                .and_then(|v| v.rsplit_once(" ("))
                .filter(|(_, s)| s.eq_ignore_ascii_case(level))
                .map_or(label, |(base, _)| base);
            if let Some(row) = self.add(slug, label, false)
                && !level.is_empty()
            {
                let levels = row["efforts"].as_array_mut().unwrap();
                if !levels.iter().any(|v| v == level) {
                    levels.push(json!(level));
                    levels.sort_by_key(|v| LEVELS.iter().position(|k| k == &string(v)));
                }
                if level == "high" {
                    row["default_effort"] = json!("high");
                }
            }
        }
    }
}

pub fn listed_models(provider: &str, source: &Value) -> Result<Vec<Value>> {
    let mut catalog = Catalog::default();
    match runtime(provider) {
        Some(Runtime::Codex) => catalog.codex(source)?,
        Some(Runtime::Claude) => catalog.claude(source),
        Some(Runtime::Antigravity) => catalog.antigravity(string(source)),
        Some(Runtime::Pi) => {
            for item in list(source) {
                let _ = catalog.add(string(&item["id"]), string(&item["name"]), false);
            }
        }
        None => anyhow::bail!("unknown model provider"),
    }
    ensure!(catalog.rows.len() <= 100, "model catalog too large");
    Ok(catalog.rows)
}
