use super::{HashMap, HashSet, Runtime, Value, json, list, runtime, string};

const GATEWAY: &str = "tico-gateway";

fn gateway(row: &Value) -> bool {
    string(&row["model"]).trim().starts_with("tico-")
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn filled(value: &Value) -> Option<&str> {
    Some(string(value).trim()).filter(|s| !s.is_empty())
}

/// Older synthetic claims name just one of the two fields.
fn provider<'a>(row: &'a Value, keys: [&str; 2]) -> Option<&'a str> {
    keys.into_iter().find_map(|key| filled(&row[key]))
}

fn place(name: &str, row: &Value) -> &'static str {
    if gateway(row) {
        return GATEWAY;
    }
    match runtime(name) {
        Some(Runtime::Claude) => "claude",
        Some(Runtime::Codex) => "codex",
        Some(Runtime::Antigravity) => "antigravity",
        Some(Runtime::Pi) => "pi",
        None => "",
    }
}

/// A subscription delivered with the turn has its own credentials, so it is
/// unaffected by a refusal recorded against the login on this computer.
fn refused(row: &Value) -> bool {
    row["subscribed"] != true && (row["ready"] == false || row["rejected"] == true)
}

/// Settings shared by every route. Session IDs stay behind on purpose.
fn hop(config: &Value, row: &Value, name: &str, model: &str, effort: Option<&str>) -> Value {
    let mut next = json!({"runtime":name, "harness":name, "model":model});
    if let Some(effort) = effort {
        next["reasoning_effort"] = json!(effort);
    }
    for field in ["verbosity", "output_style"] {
        if let Some(value) = config.get(field) {
            next[field] = value.clone();
        }
    }
    if gateway(&next) {
        // A replacement lease inherits the gateway grant only. Other
        // integrations belong to the original provider.
        let grants = &config["synthetic_integrations"];
        if grants["gateway"] == true {
            next["synthetic_integrations"] = json!({"gateway":true});
            if let Some(age) = grants.get("gateway_age_seconds") {
                next["synthetic_integrations"]["gateway_age_seconds"] = age.clone();
            }
        }
        for field in ["gateway_inputs", "gateway_limits"] {
            if let Some(catalog) = config.get(field) {
                next[field] = catalog.clone();
            }
        }
    }
    // Only these fixture scripts can follow a claim to a second child.
    let case = string(&row["synthetic_case"]);
    if matches!(
        (runtime(name), case),
        (
            Some(Runtime::Codex),
            "busy-after" | "limit" | "requirements-turn" | "requirements-thread"
        ) | (Some(Runtime::Claude), "drain-wait" | "limit")
            | (Some(Runtime::Pi), "side-notes")
            | (Some(Runtime::Antigravity), "acp-held-limit")
    ) {
        next["synthetic_case"] = json!(case);
    }
    next
}

fn set_window(next: &mut Value, choices: [Option<&Value>; 2]) {
    if let Some(window) = choices.into_iter().flatten().find(|v| !v.is_null()) {
        next["compact_at"] = window.clone();
    }
}

/// The bot's own choice keeps its model, effort and compaction window. The
/// company's blocked list and gateway pick apply only to company routes.
fn named_hop(config: &Value, row: &Value, name: &str) -> Option<Value> {
    let model = filled(&row["model"])?;
    let kind = runtime(name)?;
    if refused(row) || (gateway(row) && (kind != Runtime::Pi || config["gateway_ready"] != true)) {
        return None;
    }
    let effort = [
        &row["reasoning_effort"],
        &row["effort"],
        &config["reasoning_effort"],
    ]
    .into_iter()
    .find_map(filled);
    let mut next = hop(config, row, name, model, effort);
    set_window(&mut next, [row.get("compact_at"), config.get("compact_at")]);
    Some(next)
}

fn company_hop(config: &Value, row: &Value, used: &mut HashSet<&'static str>) -> Option<Value> {
    let name = provider(row, ["runtime", "harness"])?;
    let mut model = filled(&row["model"])?;
    let kind = runtime(name)?;
    // An older hub can pair a harness with a different provider's CLI.
    if filled(&row["harness"]).is_some_and(|h| runtime(h) != Some(kind))
        || list(&config["blocked_fallback_runtimes"])
            .iter()
            .any(|v| v == name || runtime(string(v)) == Some(kind))
    {
        return None;
    }
    if gateway(row) {
        // The relay supplies the credentials, so Pi's own login is irrelevant.
        if kind != Runtime::Pi || config["gateway_ready"] != true {
            return None;
        }
        if gateway(&json!({"model":config["gateway_fallback"]})) {
            model = filled(&config["gateway_fallback"])?;
        }
    } else if refused(row) || (kind == Runtime::Pi && config["pi_ready"] != true) {
        return None;
    }
    if !used.insert(place(name, row)) {
        return None;
    }
    let effort = filled(&config["reasoning_effort"]);
    let mut next = hop(config, row, name, model, effort);
    set_window(&mut next, [config.get("compact_at"), None]);
    Some(next)
}

/// A launch failure leaves a named model on the same login eligible.
/// Ordinary company routes only apply after a quota limit.
pub(crate) fn named_route(config: &Value) -> Option<Value> {
    let row = &config["fallback"];
    if truthy(&row["off"]) {
        return None;
    }
    named_hop(config, row, provider(row, ["harness", "runtime"])?)
}

/// Compute the ordered set before trying a turn. Only consume another entry
/// after a classified limit. Never carry a previous provider's session over.
///
/// A named fallback is the whole policy, even when it cannot run. The one
/// exception names the primary's own shared login, which the limit has already
/// exhausted. Pi signs in with a key per bot, so it has no shared login.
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
    if named == false || truthy(&named["off"]) {
        return answer;
    }
    let primary = provider(config, ["runtime", "harness"]).unwrap_or_default();
    if let Some(name) = provider(named, ["harness", "runtime"]) {
        let kind = runtime(name);
        let spent = kind.is_some()
            && kind == runtime(primary)
            && kind != Some(Runtime::Pi)
            && filled(&named["model"]).is_some();
        if !spent {
            answer.extend(named_hop(config, named, name));
            return answer;
        }
    }
    // A company row never returns to the primary's runtime. The gateway is a
    // separate place, though it also runs on Pi.
    let mut used = HashSet::from([place(primary, config), place(primary, &Value::Null)]);
    let rows = config
        .get("default_fallbacks")
        .unwrap_or(&config["fallback_models"]);
    let mut rows: Vec<_> = list(rows).iter().collect();
    rows.sort_by_key(|row| gateway(row));
    for row in rows {
        answer.extend(company_hop(config, row, &mut used));
    }
    answer
}

/// Per-login quota holds in epoch seconds. An empty login is the computer's
/// own. An unknown or past reset is a short hold, and success or sign-out
/// explicitly forgets it. Pi's keys belong to one bot and are never held here.
#[derive(Default)]
pub struct Cooldowns(HashMap<(String, String), i64>);

impl Cooldowns {
    pub fn remember(&mut self, login: &str, provider: &str, now: i64, reset: Option<i64>) {
        if runtime(provider) != Some(Runtime::Pi) {
            self.0.insert(
                (login.into(), provider.into()),
                reset
                    .filter(|at| *at > now)
                    .unwrap_or(now.saturating_add(1800)),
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

// Saved references use the spaced JSON form readers already see in prompts.
fn spaced(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(spaced).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(map) => {
            let fields: Vec<_> = map
                .iter()
                .map(|(key, v)| format!("{}: {}", json!(key), spaced(v)))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        other => other.to_string(),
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
        if truthy(&message["audience_limited"]) {
            continue;
        }
        let mut text = string(&message["body"]).trim_end().to_owned();
        for (key, label) in [("answer", "answer"), ("attachments", "Attachments")] {
            if let Some(v) = message["refs"].get(key).filter(|v| truthy(v)) {
                text.push_str(&format!("\n{label}: {}", spaced(v)));
            }
        }
        if text.trim().is_empty() {
            continue;
        }
        let author = string(&message["from_actor"]);
        let own = if author == bot { " (you)" } else { "" };
        let batch = if message["refs"]["live"]["kind"] == "batch" {
            " (batch responses)"
        } else {
            ""
        };
        let header = format!(
            "[Historical message {} from {author}{batch}{own} at {}]",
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
