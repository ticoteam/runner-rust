use super::{Value, json};
use regex::Regex;
use std::sync::LazyLock;

static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)(usage|weekly|session|monthly( usage| spending)?|spend(ing)?) limit|rate[ _]limit|usage_limit_reached|quota[_ ]exhausted|quota exceeded\. check your plan|exceeded your current quota|insufficient[ _](quota|credits)|resource_exhausted|out_of_credit|credit balance is too low|capacity available|model is at capacity|\boverloaded(_error)?\b|\b(status|http|code|api error)[: ]+(402|429|503)\b"
).unwrap()
});

fn too_large(text: &str) -> bool {
    text.contains("413")
        && (text.contains("too large") || text.contains("api error") || text.contains("status"))
        || text.contains("request_too_large")
}

fn outage(text: &str) -> bool {
    text.contains("cloudflare_error")
        || text.contains("cloudflare-5xx-errors")
        || text.contains("error code 5") && text.contains("cloudflare")
}

pub fn is_limit(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    LIMIT.is_match(text) && !outage(&lower) && !too_large(&lower)
}

/// Classify provider refusals only. Assistant prose and tool errors never
/// reach this function merely because they mention a quota or an API.
pub fn failure(text: &str) -> Value {
    let lower = text.to_ascii_lowercase();
    let has = |part: &str| lower.contains(part);
    let mut fields = json!({"error":text,"limit":false});
    let (class, code, retry) = if too_large(&lower) {
        ("validation_error", "request_too_large", false)
    } else if outage(&lower) {
        ("transport_error", "edge_outage", true)
    } else if has("authentication failed")
        || has("oauth session expired")
        || has("run /login")
        || has("incorrect api key")
        || has("invalid_api_key")
        || has("not logged in")
        || has("authentication_error")
    {
        fields["auth_rejected"] = json!(true);
        ("permission_error", "authentication_failed", false)
    } else if has("code 401") || has("status 401") || has("invalid authentication credentials") {
        ("permission_error", "api_error_401", false)
    } else if has("code 403") || has("status 403") {
        ("permission_error", "api_error_403", false)
    } else if is_limit(text) {
        let capacity = (has("capacity") || has("overloaded") || has("503"))
            && !has("quota")
            && !has("billing")
            && !has("reset");
        fields["limit"] = json!(true);
        if capacity {
            fields["capacity"] = json!(true);
        }
        (
            "usage_limit",
            if has("402") {
                "api_error_402"
            } else {
                "api_error_429"
            },
            true,
        )
    } else if has("timed out") || has("connection") || has("transport") || has("network") {
        ("transport_error", "transport_error", true)
    } else {
        fields["class"] = json!("provider_error");
        return fields;
    };
    fields["class"] = json!(class);
    fields["code"] = json!(code);
    fields["retryable"] = json!(retry);
    fields
}
