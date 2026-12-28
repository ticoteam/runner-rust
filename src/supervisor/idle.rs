//! Hourly health reports from synthetic listings. No host commands or ambient
//! environment variables are consulted, even when fixtures are missing.
use crate::{hub::Hub, manifest::Catalog, state::Config};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior, interval_at},
};

#[derive(Default)]
struct Usage {
    cpu: f64,
    mb: f64,
}

fn label(raw: &str) -> String {
    let mut short = String::new();
    for byte in raw.rsplit('/').next().unwrap_or_default().bytes() {
        if byte.is_ascii_alphanumeric() || b"-._".contains(&byte) {
            short.push(char::from(byte));
            if short.len() == 40 {
                break;
            }
        }
    }
    if short.is_empty() {
        return "unknown".into();
    }
    short
}

fn finite(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn process(line: &str) -> Option<(String, Usage)> {
    let mut rest = line;
    let mut word = || {
        let (token, remaining) = rest.trim_start().split_once(char::is_whitespace)?;
        rest = remaining;
        Some(token)
    };
    let cpu = finite(word()?)?;
    let kb = word()?.parse::<u64>().ok()?;
    let age = word()?;
    if age.len() == 5 && age.starts_with("00:") || rest.trim().is_empty() {
        return None;
    }
    let mb = kb as f64 / 1024.;
    Some((label(rest), Usage { cpu, mb }))
}

fn container(line: &str) -> Option<(String, Usage)> {
    let mut cells = line.split('\t');
    let name = label(cells.next()?);
    let cpu = finite(cells.next()?.trim().trim_end_matches('%'))?;
    let used = cells.next()?.split('/').next()?.trim();
    let (number, unit) = used.split_at(
        used.bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count(),
    );
    let unit = unit.trim_start();
    let mb = if number.is_empty() || !unit.starts_with(|c: char| c.is_ascii_alphabetic()) {
        0.
    } else {
        let scale = match unit.to_ascii_lowercase().as_str() {
            "b" => 1. / 1_048_576.,
            "kib" => 1. / 1024.,
            "kb" => 0.001,
            "gb" => 1000.,
            "gib" => 1024.,
            _ => 1.,
        };
        finite(number)? * scale
    };
    mb.is_finite().then_some((name, Usage { cpu, mb }))
}

fn threshold(value: &Value, default: f64) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(finite))
        .unwrap_or(default)
}

#[derive(Default)]
struct History(BTreeSet<String>);

impl History {
    fn sample(&mut self, settings: &Value) -> Value {
        let inputs = &settings["idle_load"];
        let cpu = threshold(&inputs["HEALTH_BUSY_CPU"], 50.);
        let mb = threshold(&inputs["HEALTH_BUSY_MB"], 2048.);
        let mut models = BTreeSet::from(["codex", "claude", "agy", "pi"].map(String::from));
        if let Ok(files) = serde_json::from_value::<BTreeMap<String, String>>(
            settings["harnesses"]["manifests"].clone(),
        ) && let Ok(catalog) = Catalog::parse(files)
        {
            models.extend(catalog.iter().map(|spec| label(&spec.executable)));
        }

        let mut usage = BTreeMap::<String, Usage>::new();
        let ps = inputs["ps"].as_str().unwrap_or_default();
        for (name, reading) in ps.lines().filter_map(process) {
            if !models.contains(&name) {
                let peak = usage.entry(format!("process:{name}")).or_default();
                peak.cpu = peak.cpu.max(reading.cpu);
                peak.mb = peak.mb.max(reading.mb);
            }
        }
        let stats = inputs["docker"].as_str().unwrap_or_default();
        for (name, reading) in stats.lines().filter_map(container) {
            usage.insert(format!("container:{name}"), reading);
        }

        let prior = std::mem::take(&mut self.0);
        let mut busy = Vec::new();
        for (name, reading) in usage {
            if reading.cpu >= cpu || reading.mb >= mb {
                if prior.contains(&name) {
                    busy.push((name.clone(), reading));
                }
                self.0.insert(name);
            }
        }
        busy.sort_unstable_by(|(left, a), (right, b)| {
            b.cpu
                .total_cmp(&a.cpu)
                .then_with(|| b.mb.total_cmp(&a.mb))
                .then_with(|| left.cmp(right))
        });
        let tenth = |n: f64| (10. * n).round() / 10.;
        let rows: Vec<_> = busy
            .into_iter()
            .take(50)
            .map(|(name, r)| json!({"name":name,"cpu":tenth(r.cpu),"mb":tenth(r.mb)}))
            .collect();
        json!({"sampled_at":Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false),"busy":rows})
    }
}

pub(super) async fn monitor(hub: Hub, path: PathBuf, mut shutdown: watch::Receiver<bool>) {
    let mut ticks = interval_at(
        Instant::now() + Duration::from_secs(60),
        Duration::from_secs(3600),
    );
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut history = History::default();
    let mut refused = false;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.wait_for(|stop| *stop) => break,
            _ = ticks.tick() => (),
        }
        let source = path.clone();
        let Ok(Ok(config)) = tokio::task::spawn_blocking(move || Config::open(&source)).await
        else {
            continue;
        };
        let report = history.sample(&config.integrations);
        match hub.post("runners/idle-load", &report, "").await {
            Ok(_) => refused = false,
            Err(error) => {
                let status = error
                    .downcast_ref::<crate::hub::Refusal>()
                    .map(|r| r.status);
                if let Some(400..=499) = status
                    && !matches!(status, Some(401 | 403 | 407 | 408 | 429))
                {
                    if !refused {
                        eprintln!("Idle load unsupported. Will retry next hour.");
                        refused = true;
                    }
                } else {
                    eprintln!("Idle load report failed. Will retry next hour.");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_names_and_mixed_units() {
        assert_eq!(label("bin/A $&.B_C-D"), "A.B_C-D");
        assert_eq!(label("bin/ø"), "unknown");
        assert_eq!(label(&"x".repeat(60)).len(), 40);
        for row in ["NaN 1 00:01:00 bad", "1 2 00:59 new", "3 4 01:00"] {
            assert!(process(row).is_none());
        }
        for (input, mb) in [
            ("2GiB", 2048.),
            ("2GB", 2000.),
            ("2048KiB", 2.),
            ("2000 KB", 2.),
            ("1048576B", 1.),
            ("512MiB", 512.),
        ] {
            let line = format!("box\t1.2%\t{input} / 9GiB");
            assert_eq!(container(&line).unwrap().1.mb, mb);
        }
        assert!(container("box\tNaN%\t3GiB").is_none());
    }

    #[test]
    fn tracks_all_busy_names_before_limiting_the_report() {
        let rows: String = (0..60)
            .map(|i| format!("{} 8 12:34 worker{i}\n", 50 + i))
            .collect();
        let input = json!({"idle_load":{"ps":rows, "HEALTH_BUSY_CPU":"NaN"}});
        let mut history = History::default();
        assert_eq!(history.sample(&input)["busy"], json!([]));
        let report = history.sample(&input);
        assert_eq!(report["busy"].as_array().unwrap().len(), 50);
        assert_eq!(report["busy"][0]["name"], "process:worker59");
        assert_eq!(report["busy"][49]["name"], "process:worker10");
        let ties = json!({"idle_load":{"ps":concat!(
            "50 2048 10:03 worker5\n50 2048 10:03 worker2\n50 4096 10:03 worker4"
        )}});
        let report = history.sample(&ties);
        assert_eq!(report["busy"][0]["name"], "process:worker4");
        assert_eq!(report["busy"][1]["name"], "process:worker2");
        history.sample(&Value::Null);
        assert_eq!(history.sample(&ties)["busy"], json!([]));
        assert_eq!(History::default().sample(&ties)["busy"], json!([]));
    }
}
