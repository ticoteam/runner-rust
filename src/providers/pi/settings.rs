use super::{Value, compact_window, json, list, string};
use crate::integrations::Lease;

// Pi triggers compaction at window minus reserve. Prefer Pi's minimum
// reserve when the window cannot fit both that and a 100k prompt.
fn reserve(window: i64, preferred: &Value) -> i64 {
    let target = compact_window(preferred).unwrap_or(250_000).max(100_000);
    (window - target).max(16_384)
}

fn limit(value: &Value, default: i64) -> i64 {
    value.as_i64().filter(|n| *n > 0).unwrap_or(default)
}

fn window(config: &Value, id: &str) -> i64 {
    limit(&config["gateway_limits"][id]["contextWindow"], 200_000)
}

fn catalog_entry(config: &Value, id: &str, name: &str) -> Value {
    let limits = &config["gateway_limits"][id];
    let mut input = vec!["text"];
    if list(&config["gateway_inputs"][id])
        .iter()
        .any(|v| v == "image")
    {
        input.push("image");
    }
    json!({
        "id":id, "name":name, "input":input, "reasoning":true,
        "thinkingLevelMap":{"max":"xhigh"},
        "contextWindow":window(config, id),
        "maxTokens":limit(&limits["maxTokens"], 32_000)
    })
}

/// Render settings.json and models.json only for a leased fixture route.
/// Neither the parent environment nor the claim can supply the endpoint.
pub(crate) fn pi_gateway(config: &Value, lease: &Lease) -> Option<(Value, Value)> {
    let selected = string(&config["model"]).trim();
    if !selected.starts_with("tico-") {
        return None;
    }
    let url = lease.environment().get("TICOAI_GATEWAY_URL")?;
    let mut models = Vec::new();
    for (tier, label) in [
        ("xlow", "X-Low"),
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
        ("xhigh", "X-High"),
    ] {
        for (suffix, speed) in [("", ""), ("-fast", " Fast")] {
            let id = format!("tico-{tier}{suffix}-1.0");
            let name = format!("Tico {label}{speed} 1.0");
            models.push(catalog_entry(config, &id, &name));
        }
    }
    if !models.iter().any(|entry| entry["id"] == selected) {
        models.push(catalog_entry(config, selected, selected));
    }
    let tokens = reserve(window(config, selected), &config["compact_at"]);
    let settings = json!({
        "compaction":{"reserveTokens":tokens},
        "retry":{"enabled":false},
        "shellCommandPrefix":"unset TICOAI_GATEWAY_KEY"
    });
    let catalog = json!({"providers":{"tico":{
        "baseUrl":url, "api":"openai-completions",
        "apiKey":"$TICOAI_GATEWAY_KEY", "models":models
    }}});
    Some((settings, catalog))
}
