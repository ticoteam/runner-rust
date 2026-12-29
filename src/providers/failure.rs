use super::{Value, json};
use regex::Regex;
use std::sync::LazyLock;

static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(usage|weekly|session|monthly( usage| spending)?|spend(ing)?) limit|rate[ _]limit|usage_limit_reached|quota[_ ]exhausted|quota exceeded\. check your plan|exceeded your current quota|insufficient[ _](quota|credits)|resource_exhausted|out_of_credit|credit balance is too low|capacity available|model is at capacity|\boverloaded(_error)?\b|\b(status|http|code|api error)[: ]+(402|429|503)\b",
    )
    .unwrap()
});

static CAPACITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)model is at capacity|no capacity available|\boverloaded(?:_error)?\b|\b(?:code|status|http) 503\b|(?:retry|try again) (?:after|in) \d+(?:\.\d+)? ?(?:s|secs?|seconds)\b",
    )
    .unwrap()
});

static QUOTA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)hit your (?:usage|session|weekly) limit|usage limit|usage_limit_reached|quota|spend(?:ing)? limit|monthly (?:usage |spend(?:ing)? )?limit|out_of_credit|billing|\bresets?\b",
    )
    .unwrap()
});

static EDGE_OUTAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)"cloudflare_error"\s*:\s*true|/cloudflare-5xx-errors/|\berror code 5\d\d\b[\s\S]*\bcloudflare\b"#,
    )
    .unwrap()
});

static AUTH_REJECTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)authentication failed|oauth session expired|run /login|incorrect api key|invalid[ _-]?(?:x-)?api[ _-]?key|api key (?:is )?(?:invalid|revoked|expired)|not logged in|authentication_error|missing meta credentials|missing bearer or basic authentication|log out and sign in again|has no refresh token; sign in again",
    )
    .unwrap()
});

static AUTH_RETRYABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)failed to refresh oauth token|another claude code process is refreshing|exited mid-refresh|oauth_refresh_lock|lock_busy|lock_timeout|unexpected status 401 unauthorized",
    )
    .unwrap()
});

fn too_large(text: &str) -> bool {
    text.contains("413")
        && (text.contains("too large") || text.contains("api error") || text.contains("status"))
        || text.contains("request_too_large")
}

pub fn is_edge_outage(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    EDGE_OUTAGE.is_match(text)
        || lower.contains("cloudflare_error")
        || lower.contains("cloudflare-5xx-errors")
        || (lower.contains("error code 5") && lower.contains("cloudflare"))
}

pub fn edge_summary(text: &str) -> Option<String> {
    static STATUS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""status"\s*:\s*(5\d\d)\b|\b(5\d\d)\b"#).unwrap());
    static TITLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""title"\s*:\s*"(?:Error )?(?:5\d\d:\s*)?([^"]{1,60})""#).unwrap()
    });
    static RAY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)"ray_id"\s*:\s*"([0-9a-f]{8,32})"|\bray id:?\s*(?:<[^>]*>\s*)*([0-9a-f]{8,32})\b"#,
        )
        .unwrap()
    });
    static ZONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)"zone"\s*:\s*"([a-z0-9.-]{1,100})""#).unwrap());
    if !is_edge_outage(text) {
        return None;
    }
    let either =
        |c: regex::Captures<'_>| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned());
    let code = STATUS.captures(text).and_then(either).unwrap_or_default();
    let words = TITLE
        .captures(text)
        .and_then(|c| c.get(1).map(|m| m.as_str().trim().to_owned()))
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| "server error".into());
    let host = ZONE
        .captures(text)
        .and_then(|c| c.get(1).map(|m| m.as_str().to_owned()))
        .unwrap_or_else(|| "Cloudflare".into());
    let head = [code, words]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Some(match RAY.captures(text).and_then(either) {
        Some(id) => format!("{head} from {host} (Cloudflare ray {id})"),
        None => format!("{head} from {host} (Cloudflare)"),
    })
}

/// Codex skips a refresh when another process already replaced the login.
/// That is not a sign-in to renew; the next turn reads the newer login.
pub fn is_login_changed(text: &str) -> bool {
    text.to_ascii_lowercase()
        .contains("since logged out or signed in to another account")
}

pub fn is_auth_rejected(text: &str) -> bool {
    !is_login_changed(text) && AUTH_REJECTED.is_match(text)
}

pub fn is_auth_retryable(text: &str) -> bool {
    AUTH_RETRYABLE.is_match(text) && !is_auth_rejected(text)
}

pub fn is_limit(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    LIMIT.is_match(text) && !is_edge_outage(text) && !too_large(&lower)
}

pub fn is_capacity(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    CAPACITY.is_match(text) && !QUOTA.is_match(text) && !is_edge_outage(text) && !too_large(&lower)
}

/// Classify provider refusals only. Assistant prose and tool errors never
/// reach this function merely because they mention a quota or an API.
pub fn failure(text: &str) -> Value {
    let lower = text.to_ascii_lowercase();
    let has = |part: &str| lower.contains(part);
    let mut fields = json!({"error":text,"limit":false});
    let (class, code, retry) = if too_large(&lower) {
        ("validation_error", "request_too_large", false)
    } else if is_edge_outage(text) {
        ("transport_error", "edge_outage", true)
    } else if is_auth_rejected(text) {
        fields["auth_rejected"] = json!(true);
        ("permission_error", "authentication_failed", false)
    } else if has("code 401") || has("status 401") || has("invalid authentication credentials") {
        ("permission_error", "api_error_401", false)
    } else if has("code 403") || has("status 403") {
        ("permission_error", "api_error_403", false)
    } else if is_limit(text) {
        let capacity = is_capacity(text)
            || ((has("capacity") || has("overloaded") || has("503"))
                && !has("quota")
                && !has("billing")
                && !has("reset"));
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
