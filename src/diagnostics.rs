//! One-shot diagnostics over the temporary fixture. Only explicit worktree
//! commands prepare checkouts.
mod worktree;
pub(super) use worktree::worktree;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use runner_rust::{
    accounts::Accounts,
    hub::{Hub, Refusal, segment},
    jobs, services,
    state::{
        Config,
        flight::{MARKS, project},
        temporary,
    },
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    time::Duration,
};

/// A bounded retry budget per CLI request. POST attempts share an operation
/// key and PATCH retries write the same proof to the same link.
pub(super) struct CommandHub {
    hub: Hub,
    retries: u32,
}

impl CommandHub {
    pub(super) fn new(origin: &str, retries: u32) -> Result<Self> {
        Ok(Self {
            hub: Hub::new(origin)?,
            retries,
        })
    }

    pub(super) async fn get(&self, path: &str) -> Result<Value> {
        self.request(path, None, false).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(path, Some(body), false).await
    }

    async fn patch(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(path, Some(body), true).await
    }

    async fn request(&self, path: &str, body: Option<&Value>, patch: bool) -> Result<Value> {
        let key = uuid::Uuid::new_v4().to_string();
        let mut attempt = 0;
        loop {
            let result = match body {
                None => self.hub.get(path).await,
                Some(value) if patch => self.hub.patch(path, value).await,
                Some(value) => self.hub.post(path, value, &key).await,
            };
            let Err(error) = &result else {
                return result;
            };
            if attempt == self.retries
                || !error.downcast_ref::<Refusal>().is_some_and(Refusal::retry)
            {
                return result;
            }
            tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            attempt += 1;
        }
    }
}

pub fn runner_id(config: &Config) -> Result<&str> {
    segment(
        config.integrations["runner_id"]
            .as_str()
            .unwrap_or("synthetic-runner"),
    )
}

pub async fn adopt(
    config: &Config,
    hub: &CommandHub,
    team: Option<&str>,
    bots: &[String],
) -> Result<Vec<String>> {
    let team = team.filter(|t| !t.is_empty());
    ensure!(team.is_some() || !bots.is_empty(), "choose --team or --bot");
    let here = runner_id(config)?;
    let eligible = hub.get("runners/eligible").await?;
    let mut matched = false;
    let mut selected = Vec::new();
    let mut seen = BTreeSet::new();
    for row in eligible.as_array().context("expected eligible bots")? {
        if team.is_none_or(|t| row["team"] != t) && !bots.iter().any(|b| row["bot"] == b.as_str()) {
            continue;
        }
        matched = true;
        if row["runner_id"] == here {
            continue;
        }
        let name = segment(row["bot"].as_str().context("missing bot name")?)?;
        ensure!(seen.insert(name), "ambiguous eligible bot");
        let generation = row["generation"]
            .as_u64()
            .context("missing assignment generation")?;
        selected.push((name, generation));
    }
    ensure!(matched, "no eligible bots match that scope");
    let mut assigned = Vec::new();
    for (bot, generation) in selected {
        let body = json!({"bot":bot,"expected_generation":generation});
        hub.post("runners/adopt", &body).await?;
        assigned.push(bot.to_owned());
    }
    Ok(assigned)
}

fn repositories(config: &Config, reply: &Value) -> Vec<Value> {
    reply["repositories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = row["full_name"].as_str()?;
            if jobs::address(name).ok()? != format!("https://github.com/{name}.git") {
                return None;
            }
            let saved = &config.integrations["repository_status"][name];
            Some(json!({
                "full_name":name,
                "state":saved["state"].as_str().unwrap_or("cloning"),
                "last_fetch":saved["last_fetch"],
                "size_mb":saved["size_mb"].as_u64().unwrap_or_default()
            }))
        })
        .collect()
}

pub async fn doctor(config: &Config, hub: &CommandHub) -> Result<(Value, bool)> {
    let assignments = hub.get("runners/assignments").await?;
    let rows = assignments.get("assignments").unwrap_or(&assignments);
    let mut candidates = BTreeMap::new();
    for entry in rows.as_array().context("expected assignments")? {
        if entry["state"] != "archived" {
            let bot = segment(entry["bot"].as_str().context("missing bot")?)?;
            candidates.insert(bot, entry);
        }
    }

    let accounts = Accounts::new(config)?;
    let mut readiness = services::readiness(&json!(candidates.values().collect::<Vec<_>>()));
    readiness["runtimes"] = accounts.readiness();
    readiness["engine"] = json!({"name":"rust","build":super::BUILD_ID});
    if let Some(manager) = runner_rust::harnesses::Harnesses::open(config)? {
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        readiness["harnesses"] = manager.report(&readiness["runtimes"], now);
    }
    if config.screen {
        readiness["screen"] = json!({"available":true, "synthetic":true});
    }
    let mut checks = Vec::new();
    for (bot, entry) in candidates {
        let settings = entry.get("config").unwrap_or(entry);
        let row = &mut readiness["bots"][bot];
        let store = config.root().join("runner-state");
        if !store.is_symlink() && store.is_dir() {
            services::add_skill_commands(
                &store,
                bot,
                settings["repo"].as_str().unwrap_or_default(),
                row,
            );
        }
        let runtime = match row["runtime"].as_str().unwrap_or_default() {
            "agy" => "antigravity",
            "claude-code" => "claude",
            other => other,
        };
        ensure!(settings.is_object(), "expected bot configuration");
        let mut hop = settings.clone();
        hop["runtime"] = json!(runtime);
        if let Some(harness) = settings["harness"].as_str().filter(|s| !s.is_empty())
            && !matches!(
                harness,
                "claude" | "claude-code" | "codex" | "antigravity" | "agy" | "pi"
            )
        {
            let harness = segment(harness).unwrap_or("unknown");
            row["problems"]
                .as_array_mut()
                .context("expected problems")?
                .push(json!(format!(
                    "This runner does not run the {harness} harness"
                )));
            row["ready"] = json!(false);
        }
        if row["ready"] == true {
            match accounts.choose(entry, &hop) {
                Ok(lease) => row["profile"] = json!(lease.profile),
                Err(_) => {
                    row["ready"] = json!(false);
                    row["sign_in"] = json!("missing");
                    row["problems"] = json!(["Synthetic account or runtime unavailable"]);
                }
            }
        }
        let mut check = row.clone();
        check["bot"] = json!(bot);
        checks.push(check);
    }
    let ready = checks.iter().all(|c| c["ready"] == true);
    let repos = hub.get("runners/me/repositories").await.unwrap_or_default();
    let report = json!({
        "runner_id":runner_id(config)?,
        "checks":checks,
        "readiness":readiness,
        "repositories":repositories(config, &repos),
        "credentials_directory":null,
        "note":"Synthetic checks only. No provider or checkout was started."
    });
    Ok((report, ready))
}

fn window(text: &str) -> Result<f64> {
    let text = text.trim();
    let (number, scale) = match text.as_bytes().last() {
        Some(b's') => (&text[..text.len() - 1], 1.0),
        Some(b'm') => (&text[..text.len() - 1], 60.0),
        Some(b'h') => (&text[..text.len() - 1], 3600.0),
        Some(b'd') => (&text[..text.len() - 1], 86400.0),
        _ => (text, 1.0),
    };
    ensure!(
        number.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
        "invalid duration"
    );
    let seconds = number.parse::<f64>().context("invalid duration")? * scale;
    ensure!(seconds.is_finite(), "duration overflow");
    Ok(seconds)
}

fn record(bytes: &[u8], cutoff: f64) -> Option<Value> {
    let row: Value = serde_json::from_slice(bytes).ok()?;
    let ts = row["ts"].as_f64().or_else(|| {
        let date = DateTime::parse_from_rfc3339(row["ts"].as_str()?).ok()?;
        Some(date.timestamp_millis() as f64 / 1000.0)
    })?;
    if ts < cutoff
        || !matches!(
            row["kind"].as_str(),
            Some(
                "runner.start"
                    | "runner.turn"
                    | "runner.heartbeat"
                    | "runner.git"
                    | "runner.process"
            )
        )
    {
        return None;
    }
    let kind = row["kind"].as_str()?.to_owned();
    let mut row = project(&kind, row)?;
    row["ts"] = json!(ts);
    Some(row)
}

pub fn flight(dir: &Path, since: &str, json: bool) -> Result<()> {
    let cutoff = Utc::now().timestamp_millis() as f64 / 1000.0 - window(since)?;
    let mut found = false;
    let mut records = Vec::new();
    ensure!(!dir.is_symlink(), "invalid flight directory");
    if dir.try_exists()? {
        let dir = temporary(dir)?;
        for suffix in [".4", ".3", ".2", ".1", ""] {
            let path = dir.join(format!("flight.ndjson{suffix}"));
            ensure!(!path.is_symlink(), "invalid flight file");
            if path.try_exists()? {
                let meta = path.metadata()?;
                #[cfg(unix)]
                ensure!(
                    std::os::unix::fs::MetadataExt::nlink(&meta) == 1,
                    "invalid flight file"
                );
                ensure!(
                    meta.is_file() && meta.len() <= 16 * 1024 * 1024,
                    "invalid flight file"
                );
                found = true;
                for line in BufReader::new(File::open(path)?).split(b'\n') {
                    if let Some(row) = record(&line?, cutoff) {
                        records.push(row);
                    }
                }
            }
        }
    }
    if json {
        records.sort_by_key(|row| {
            Reverse(
                row["total_ms"]
                    .as_u64()
                    .unwrap_or_else(|| number(row, "ms")),
            )
        });
        println!("{}", json!({"since":since, "records":records}));
    } else if found {
        println!("Flight file flight.ndjson since {}", iso(cutoff));
        print_summary(&records);
    } else {
        println!(
            "No flight file in this fixture (the Rust runner writes flight.ndjson there while it runs)"
        );
    }
    Ok(())
}

fn iso(ts: f64) -> String {
    DateTime::<Utc>::from_timestamp(ts.floor() as i64, 0)
        .map(|d| d.to_rfc3339())
        .unwrap_or_default()
}

fn clock(row: &Value) -> String {
    iso(row["ts"].as_f64().unwrap_or_default())
        .get(11..19)
        .unwrap_or_default()
        .to_owned()
}

fn number(row: &Value, key: &str) -> u64 {
    row[key].as_u64().unwrap_or_default()
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn seconds(ms: u64) -> String {
    format!("{:.1}s", ms as f64 / 1000.0)
}

fn median(values: &mut [u64]) -> String {
    if values.is_empty() {
        return "-".into();
    }
    let middle = values.len() / 2;
    seconds(*values.select_nth_unstable(middle).1)
}

fn marks(turn: &Value) -> Vec<(&'static str, u64)> {
    let mut times: Vec<_> = MARKS
        .iter()
        .filter_map(|&mark| turn["phases"][mark].as_u64().map(|ms| (mark, ms)))
        .collect();
    times.sort_by_key(|&(_, ms)| ms);
    times
}

fn print_turns(turns: &[&Value]) {
    println!("\nTurns: {}", turns.len());
    for turn in turns.iter().rev().take(20) {
        print!(
            "  {} {} {} {} {}",
            clock(turn),
            text(turn, "bot"),
            text(turn, "runtime"),
            text(turn, "outcome"),
            seconds(number(turn, "total_ms"))
        );
        for (name, ms) in marks(turn) {
            if name != "claimed" {
                print!(" {name}+{}", seconds(ms));
            }
        }
        println!();
    }
    let mut gaps = BTreeMap::new();
    let mut cached = Vec::new();
    let mut fetched = Vec::new();
    let (mut asked, mut acknowledged) = (0, 0);
    for turn in turns {
        for pair in marks(turn).windows(2) {
            let key = (pair[0].0, pair[1].0);
            gaps.entry(key)
                .or_insert_with(Vec::new)
                .push(pair[1].1 - pair[0].1);
        }
        let phases = &turn["phases"];
        if let (Some(start), Some(end)) =
            (phases["prepared"].as_u64(), phases["refreshed"].as_u64())
        {
            if phases["fetch_skipped"].is_u64() {
                cached.push(end.saturating_sub(start));
            }
            if phases["fetched_first"].is_u64() {
                fetched.push(end.saturating_sub(start));
            }
        }
        if phases["acknowledged"].is_u64() {
            acknowledged += 1;
            if phases["start_asked"].is_u64() {
                asked += 1;
            }
        }
    }
    if !gaps.is_empty() {
        println!("\nSlowest phases (max, median, turns):");
        let mut ranked: Vec<_> = gaps
            .into_iter()
            .map(|(step, values)| {
                let max = values.iter().copied().max().unwrap_or_default();
                (max, step, values)
            })
            .collect();
        ranked.sort_by_key(|item| Reverse(item.0));
        for (max, (from, to), mut values) in ranked.into_iter().take(8) {
            println!(
                "  {from} -> {to}: {} max, {} median, {}",
                seconds(max),
                median(&mut values),
                values.len()
            );
        }
    }
    if !cached.is_empty() || !fetched.is_empty() {
        println!(
            "\nChat turns' checkout refresh (prepared -> refreshed, median): {} on the runner's recent fetch ({} turns), {} fetching first ({} turns)",
            median(&mut cached),
            cached.len(),
            median(&mut fetched),
            fetched.len()
        );
    }
    if acknowledged > 0 {
        println!(
            "\nStart-place asks before `started`: {asked} of {acknowledged} turns asked at least once"
        );
    }
}

fn print_summary(records: &[Value]) {
    let mut starts = 0;
    let mut turns = Vec::new();
    let mut beats = Vec::new();
    let mut git = Vec::new();
    let (mut dropped, mut peak) = (0_u64, 0_u64);
    let mut latest = None;
    for record in records {
        match text(record, "kind") {
            "runner.start" => starts += 1,
            "runner.turn" => turns.push(record),
            "runner.process" => {
                latest = Some(record);
                peak = peak.max(number(record, "rss_bytes"));
                dropped = dropped.saturating_add(number(record, "dropped"));
            }
            "runner.heartbeat" => beats.push(record),
            "runner.git" => git.push(record),
            _ => {}
        }
    }
    if starts > 0 {
        println!("Runner starts: {starts}");
    }
    print_turns(&turns);
    let failures = beats.iter().filter(|h| h["ok"] == false).count();
    println!(
        "\nSlow or failed heartbeats: {} ({failures} failed; slow is 1.0s+)",
        beats.len()
    );
    beats.sort_by_key(|h| Reverse(number(h, "ms")));
    for row in beats.into_iter().take(5) {
        print!(
            "  {} {} tries {}",
            clock(row),
            seconds(number(row, "ms")),
            number(row, "tries")
        );
        if row["ok"] != true {
            print!(" failed ({} {})", row["status"], text(row, "code"));
        }
        println!();
    }
    println!("\nSlow git commands: {} (slow is 2.0s+)", git.len());
    git.sort_by_key(|row| Reverse(number(row, "ms")));
    for row in git.into_iter().take(10) {
        println!(
            "  {} git {} {} {}{}",
            clock(row),
            text(row, "verb"),
            text(row, "repo"),
            seconds(number(row, "ms")),
            row["fault"]
                .as_str()
                .map(|f| format!(" {f}"))
                .unwrap_or_default()
        );
    }
    if let Some(row) = latest {
        println!(
            "\nProcess: {} MB resident now, {} MB peak; {} turns open",
            number(row, "rss_bytes") >> 20,
            peak >> 20,
            number(row, "turns")
        );
    }
    println!("Dropped records: {dropped}");
}
