mod process;

pub(super) use process::Workers;
pub use process::watcher_child;

use super::{Hub, Services, hash, items, state, string};
use anyhow::{Context, Result, ensure};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

const STATE_LIMIT: usize = 1024 * 1024;
const OUTPUT_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct WatchSpec {
    pub name: String,
    pub argv: Vec<String>,
    pub every: u64,
    pub timeout: u64,
}

fn duration(input: &Value) -> Result<u64> {
    if let Some(n) = input.as_f64() {
        return Ok(n as u64);
    }
    let text = string(input).trim();
    let mut chars = text.chars();
    let unit = match chars.next_back() {
        Some('s') => 1,
        Some('m') => 60,
        Some('h') => 3600,
        _ => anyhow::bail!("unsupported duration"),
    };
    let n = chars.as_str().trim();
    ensure!(
        n.len() <= 5 && n.bytes().all(|c| c.is_ascii_digit()),
        "invalid duration"
    );
    Ok(n.parse::<u64>()? * unit)
}

fn split(command: &str) -> Result<Vec<String>> {
    ensure!(command.chars().count() <= 300, "watcher command too long");
    let mut output = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut active = false;
    let mut input = command.chars();
    while let Some(c) = input.next() {
        match c {
            '\\' if quote != Some('\'') => {
                let next = input.next().context("trailing escape")?;
                if quote == Some('"') && !matches!(next, '"' | '\\') {
                    current.push('\\');
                }
                current.push(next);
            }
            '"' | '\'' if quote.is_none() => quote = Some(c),
            _ if quote == Some(c) => quote = None,
            _ if quote.is_none() && c.is_ascii_whitespace() => {
                if active {
                    output.push(std::mem::take(&mut current));
                    active = false;
                }
                continue;
            }
            _ => current.push(c),
        }
        active = true;
    }
    ensure!(quote.is_none(), "unclosed quote");
    if active {
        output.push(current);
    }
    ensure!((1..=20).contains(&output.len()), "invalid argument count");
    let program = &output[0];
    ensure!(
        !program.starts_with('/')
            && !program.contains(['\\', '\0'])
            && !program.split('/').any(|s| s == "..")
            && program.split('/').any(|s| !matches!(s, "" | ".")),
        "watcher must name a repository file"
    );
    Ok(output)
}

pub fn watchers(entries: &Value) -> Result<Vec<WatchSpec>> {
    if entries.is_null() {
        return Ok(vec![]);
    }
    ensure!(
        entries.is_array() && items(entries).len() <= 10,
        "invalid watcher list"
    );
    let mut seen = BTreeSet::new();
    let mut specs = Vec::new();
    for row in items(entries) {
        let fields = row.as_object().context("watcher must be a mapping")?;
        ensure!(
            fields
                .keys()
                .all(|k| matches!(k.as_str(), "run" | "name" | "every" | "timeout" | "enabled")),
            "unknown watcher field"
        );
        let name = string(&row["name"]);
        ensure!(
            !name.is_empty()
                && !name.starts_with('-')
                && name.len() <= 40
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && seen.insert(name),
            "invalid or duplicate watcher"
        );
        let argv = split(string(&row["run"]))?;
        let every = duration(&row["every"])?;
        let timeout = if row["timeout"].is_null() || row["timeout"] == "" {
            60
        } else {
            duration(&row["timeout"])?
        };
        ensure!(
            (60..=86400).contains(&every) && (1..=300).contains(&timeout),
            "invalid watcher timing"
        );
        if row["enabled"] != false {
            specs.push(WatchSpec {
                name: name.into(),
                argv,
                every,
                timeout,
            });
        }
    }
    Ok(specs)
}

fn event(line: &str) -> Option<Value> {
    let raw: Value = serde_json::from_str(line.strip_prefix("tico-event ")?).ok()?;
    if !matches!(string(&raw["op"]), "task" | "comment" | "done")
        || string(&raw["key"]).trim().is_empty()
    {
        return None;
    }
    let mut out = json!({"op":raw["op"]});
    for (key, max) in [
        ("key", 200),
        ("ref", 100),
        ("title", 300),
        ("body", 20_000),
        ("text", 8_000),
        ("note", 2_000),
    ] {
        if let Some(text) = raw[key].as_str() {
            out[key] = json!(text.chars().take(max).collect::<String>());
        }
    }
    if raw["incident"] == true {
        out["incident"] = json!(true);
    }
    Some(out)
}

pub fn events(text: &str) -> (Vec<Value>, String) {
    let mut rows = Vec::new();
    let mut log = Vec::new();
    let lines = text.replace("\r\n", "\n");
    for line in lines.split_terminator([
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ]) {
        if rows.len() < 50
            && let Some(row) = event(line)
        {
            rows.push(row);
        } else {
            log.push(line);
        }
    }
    (rows, log.join("\n"))
}

fn stamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn cursor(path: &Path) -> Result<Value> {
    if !path.try_exists()? {
        return Ok(Value::Null);
    }
    ensure!(path.symlink_metadata()?.len() <= STATE_LIMIT as u64);
    state::read(path)
}

struct Run {
    started: String,
    output: String,
    timed_out: bool,
    exit: i64,
    previous: Value,
    next: Value,
}

impl Run {
    async fn report(self, hub: &Hub, path: &Path, bot: &str, spec: &WatchSpec) -> Result<Value> {
        let (rows, log) = events(&self.output);
        let log = log.trim();
        let tail = log
            .chars()
            .skip(log.chars().count().saturating_sub(2000))
            .collect::<String>();
        let body = json!({"name":spec.name,"bot":bot,"events":rows,"output":tail,"every":spec.every,
            "started":self.started,"finished":stamp(),"timed_out":self.timed_out,"exit":self.exit});
        let identity = if self.next.is_null() {
            String::new()
        } else {
            hash(serde_json::to_vec(&(
                &spec.name,
                bot,
                &self.previous,
                &self.next,
                &rows,
                &tail,
                self.exit,
                self.timed_out,
            ))?)
        };
        hub.post("runners/watchers", &body, &identity).await?;
        if !self.next.is_null() {
            state::write(path, &self.next)?;
        }
        Ok(body)
    }
}

impl Services {
    /// The proposed snapshot becomes current only after acknowledgment.
    /// A replay with the same cursor can return the same report key.
    pub(super) async fn watch(&self, bot: &str, spec: &WatchSpec, sample: &Value) -> Result<Value> {
        let name = &spec.name;
        let path = self
            .directory
            .join(format!("watch-{}.json", hash(format!("{bot}/{name}"))));
        let previous = cursor(&path)?;
        ensure!(
            sample.get("expected").is_none_or(|v| *v == previous),
            "unexpected cursor"
        );
        let next = &sample["state"];
        ensure!(
            serde_json::to_vec(next)?.len() <= STATE_LIMIT,
            "oversize snapshot"
        );
        let raw = string(&sample["output"]).as_bytes();
        let mut output = String::from_utf8_lossy(&raw[..raw.len().min(OUTPUT_LIMIT)]).into_owned();
        let mut values = items(&sample["redact"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        values.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for secret in values {
            output = output.replace(secret, "[redacted]");
        }
        let timeout = sample["elapsed"].as_u64().unwrap_or(0) >= spec.timeout;
        let exit = if timeout {
            -9
        } else {
            sample["exit"].as_i64().unwrap_or(0).clamp(-255, 255)
        };
        Run {
            started: stamp(),
            output,
            timed_out: timeout,
            exit,
            previous,
            next: next.clone(),
        }
        .report(&self.hub, &path, bot, spec)
        .await
    }
}
