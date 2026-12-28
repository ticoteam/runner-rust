//! ACP diagnostic text and quoted questions. The environment here is
//! fixture metadata only. Never inspect the process environment.
use super::*;

const MASK: &str = "[redacted]";

static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)\b(?:basic|bearer)\s+\S+|"#,
        r#"(?:token|password|secret|api[ _-]?key)["']?\s*[=:]\s*(?:"[^"]*"|'[^']*'|\S+)|"#,
        r#"\b(?:sk|pk|xai|gsk|ghp|github_pat)[_-][\w-]{6,}|"#,
        r#"https?://[^\s/]+@[^\s/]+|[a-z0-9_+=-]{32,}"#,
    ))
    .unwrap()
});

pub(super) fn safe(text: &str, env: &Value) -> String {
    let mut values = Vec::new();
    if let Some(map) = env.as_object() {
        for (name, field) in map {
            let name = name.to_ascii_lowercase();
            if ["token", "password", "secret", "api_key"]
                .iter()
                .any(|key| name.contains(key))
            {
                let raw = string(field).trim();
                if raw.chars().take(8).count() == 8 {
                    values.push(raw);
                    if let Some((_, tail)) = raw.split_once(':')
                        && tail.chars().take(8).count() == 8
                    {
                        values.push(tail);
                    }
                }
                // Bound repeated scans even for a malformed fixture.
                if values.len() > 64 {
                    return MASK.to_owned();
                }
            }
        }
    }
    values.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
    let mut clean = text.to_owned();
    for value in values {
        clean = clean.replace(value, MASK);
    }
    CREDENTIAL.replace_all(&clean, MASK).into_owned()
}

fn google_unreachable(body: &str) -> bool {
    static SERVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)oauth|googleapis|accounts\.google|token (refresh|exchange)").unwrap()
    });
    static DOWN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)no such host|temporary failure in name resolution|network is unreachable|",
            r"connection refused|dial tcp|i/o timeout|tls: |500 internal server error|",
            r"status 50[234]|gateway timeout|bad gateway|service unavailable"
        ))
        .unwrap()
    });
    SERVICE.is_match(body) && DOWN.is_match(body)
}

impl Adapter {
    // Only the bounded message can be quoted. Extra data supplies hints
    // for classification and reset time, never text for the hub.
    pub(super) fn acp_failure(&self, error: &Value) -> Value {
        let message = string(&error["message"]).trim();
        let data = &error["data"];
        let mut body = message.to_owned();
        if !data.is_null() {
            body.push(' ');
            match data.as_str() {
                Some(text) => body.push_str(text),
                None => body.push_str(&data.to_string()),
            }
        }
        if google_unreachable(&body) {
            return failure("Antigravity could not reach Google (network error)");
        }
        let sign_in = match error["code"].as_i64() {
            Some(-32000) => true,
            Some(-32603) => message.starts_with("No browser is available here"),
            _ => false,
        };
        let mut fields = if sign_in {
            failure("Authentication failed")
        } else {
            refused(&body)
        };
        let safe = self.acp_diagnostic(message);
        let safe = if safe.is_empty() {
            "Antigravity request failed"
        } else {
            &safe
        };
        let label = if sign_in
            && !safe
                .to_ascii_lowercase()
                .contains("authentication required")
        {
            "Authentication required: "
        } else if fields["limit"] == true && !is_limit(safe) {
            "Antigravity usage limit: "
        } else {
            ""
        };
        fields["error"] = json!(format!(
            "{label}{}",
            safe.chars().take(1000).collect::<String>()
        ));
        fields
    }
}
