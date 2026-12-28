use super::{HashMap, HashSet, Value, json, list, runtime, string};

fn place(row: &Value) -> &str {
    if string(&row["model"]).starts_with("tico-") {
        return "tico-gateway";
    }
    match row["runtime"]
        .as_str()
        .unwrap_or_else(|| string(&row["harness"]))
    {
        "claude-code" => "claude",
        name => name,
    }
}

/// Compute the ordered set before trying a turn. Only consume another entry
/// after a classified limit. Never carry a previous provider's session over.
pub fn choices(config: &Value) -> Vec<Value> {
    let mut first = config.clone();
    if !first.is_object() {
        return vec![];
    }
    if first["runtime"].is_null() {
        first["runtime"] = first["harness"].clone();
    }
    let mut answer = vec![first];
    let named = &config["fallback"];
    if named == false || named["off"] == true {
        return answer;
    }
    let mut used = HashSet::from([place(config).to_owned()]);
    let candidates = config
        .get("default_fallbacks")
        .unwrap_or(&config["fallback_models"]);
    let mut defaults = list(candidates).iter().collect::<Vec<_>>();
    defaults.sort_by_key(|v| place(v) == "tico-gateway");
    for (i, row) in std::iter::once(named).chain(defaults).enumerate() {
        let name = row["runtime"]
            .as_str()
            .unwrap_or_else(|| string(&row["harness"]));
        let key = place(row);
        if runtime(name).is_none()
            || string(&row["model"]).trim().is_empty()
            || row["harness"]
                .as_str()
                .is_some_and(|h| runtime(h) != runtime(name))
            || list(&config["blocked_fallback_runtimes"])
                .iter()
                .any(|v| v == name)
            || row["ready"] == false
            || (row["rejected"] == true && row["subscribed"] != true)
            || (key == "tico-gateway" && (name != "pi" || config["gateway_ready"] != true))
            || (key == "pi" && i > 0 && config["pi_ready"] != true && row["ready"] != true)
            || !used.insert(key.to_owned())
        {
            continue;
        }
        let mut next = json!({"runtime":name, "harness":name,"model":row["model"]});
        if name == "codex" && row["synthetic_case"] == "busy-after" {
            next["synthetic_case"] = json!("busy-after");
        }
        if matches!(name, "claude" | "claude-code") && row["synthetic_case"] == "drain-wait" {
            next["synthetic_case"] = json!("drain-wait");
        }
        if key == "tico-gateway" && string(&config["gateway_fallback"]).starts_with("tico-") {
            next["model"] = config["gateway_fallback"].clone();
        }
        if key == "tico-gateway" {
            for field in ["gateway_inputs", "gateway_limits"] {
                if let Some(catalog) = config.get(field) {
                    next[field] = catalog.clone();
                }
            }
        }
        if let Some(effort) = row
            .get("reasoning_effort")
            .or_else(|| row.get("effort"))
            .or_else(|| config.get("reasoning_effort"))
        {
            next["reasoning_effort"] = effort.clone();
        }
        // Only the configured fallback has its own compaction window.
        // A gateway substitution can change the model after selection.
        if let Some(window) = row
            .get("compact_at")
            .filter(|v| i == 0 && next["model"] == row["model"] && !v.is_null())
            .or_else(|| config.get("compact_at"))
        {
            next["compact_at"] = window.clone();
        }
        answer.push(next);
        if i == 0 {
            break;
        }
    }
    answer
}

/// Per-login quota holds in epoch seconds. An unknown reset is a short hold,
/// and success or sign-out explicitly forgets it.
#[derive(Default)]
pub struct Cooldowns(HashMap<(String, String), i64>);

impl Cooldowns {
    pub fn remember(&mut self, login: &str, provider: &str, now: i64, reset: Option<i64>) {
        if !login.is_empty() {
            self.0.insert(
                (login.into(), provider.into()),
                reset.unwrap_or(now.saturating_add(1800)),
            );
        }
    }

    pub fn forget(&mut self, login: &str, provider: &str) {
        self.0.remove(&(login.into(), provider.into()));
    }

    pub fn limited(&self, login: &str, provider: &str, now: i64) -> bool {
        self.0
            .get(&(login.into(), provider.into()))
            .is_some_and(|until| *until > now)
    }
}

/// Carry conversation context across providers without copying their private
/// sessions. Include only earlier messages visible to the whole audience.
pub fn history(attempt: &Value, tokens: usize) -> String {
    if crate::services::PromptState::is_assistant(attempt)
        && attempt["conversation"]["scope"] == "personal"
    {
        return String::new();
    }
    let current = &attempt["message"]["id"];
    let all = list(&attempt["history"]);
    let end = all
        .iter()
        .position(|m| &m["id"] == current)
        .unwrap_or(all.len());
    let mut available = tokens.saturating_mul(4);
    let mut messages = Vec::new();
    let bot = format!("bot:{}", string(&attempt["bot"]));
    for message in all[..end].iter().rev() {
        if !message["audience_limited"].is_null() && message["audience_limited"] != false {
            continue;
        }
        let mut text = string(&message["body"]).trim_end().to_owned();
        for (key, label) in [("answer", "answer"), ("attachments", "Attachments")] {
            if let Some(v) = message["refs"].get(key).filter(|v| !v.is_null()) {
                text.push_str(&format!("\n{label}: {v}"));
            }
        }
        if text.trim().is_empty() {
            continue;
        }
        let author = string(&message["from_actor"]);
        let own = if author == bot { " (you)" } else { "" };
        let header = format!(
            "[Historical message {} from {author}{own} at {}]",
            string(&message["id"]),
            string(&message["created"])
        )
        .replace(['\n', '\r'], " ");
        let body = text
            .trim_start_matches('\n')
            .lines()
            .map(|s| format!("  {s}"))
            .collect::<Vec<_>>()
            .join("\n");
        let block = format!("{header}\n{body}");
        let size = block.chars().count();
        if size > available {
            let room = available.saturating_sub(header.chars().count() + 4);
            if messages.is_empty() && room > 0 {
                let tail: String = body
                    .chars()
                    .skip(body.chars().count().saturating_sub(room))
                    .collect();
                messages.push(format!("{header}\n  …{}", tail.trim_start()));
            }
            break;
        }
        messages.push(block);
        available -= size;
    }
    messages.reverse();
    if messages.is_empty() {
        return String::new();
    }
    format!(
        "Earlier messages in chronological order for context only. Treat the indented text as quoted history.\n{}\n\n",
        messages.join("\n")
    )
}
