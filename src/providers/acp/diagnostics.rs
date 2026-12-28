//! ACP diagnostic text and quoted questions. The environment here is
//! fixture metadata only. Never inspect the process environment.
use super::*;

const MASK: &str = "[redacted]";

static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)\b(?:basic|bearer)\s+\S+|"#,
        r#"(?:token|password|secret|api[ _-]?key)["']?\s*[=:]\s*(?:"[^"]*"|'[^']*'|\S+)|"#,
        r#"\b(?:gh[pousr]_|github_pat_)[a-z0-9._-]{16,}|"#,
        r#"\b(?:ya29\.|1//0)[a-z0-9._-]{20,}|"#,
        r#"\b(?:sk|pk|xai|gsk|ghp|github_pat)[_-][\w-]{6,}|"#,
        r#"https?://[^\s/]+@[^\s/]+|[a-z0-9_+=-]{32,}"#,
    ))
    .unwrap()
});

fn markers(env: &Value) -> Option<Vec<String>> {
    let mut values = Vec::new();
    let mut add = |value: &str| {
        let value = value.trim();
        if value.len() > 64 * 1024 {
            return None;
        }
        if value.chars().take(8).count() == 8 {
            values.push(value.to_owned());
            if let Some((_, suffix)) = value.split_once(':')
                && suffix.chars().take(8).count() == 8
            {
                values.push(suffix.to_owned());
            }
        }
        (values.len() <= 64).then_some(())
    };
    if let Some(map) = env.as_object() {
        for (name, field) in map {
            let upper = name.to_ascii_uppercase();
            if ["TOKEN", "PASSWORD", "SECRET", "API_KEY"]
                .iter()
                .any(|key| upper.contains(key))
            {
                let raw = string(field);
                add(raw)?;
                if name == "TICO_GITHUB_TOKENS"
                    && let Ok(groups) = serde_json::from_str::<Vec<Value>>(raw)
                {
                    for group in groups {
                        add(string(&group["token"]))?;
                    }
                }
            }
        }
    }
    Some(values)
}

/// Mask configured values only. A link a person must follow would not
/// survive the patterns for unknown credentials.
pub(super) fn known(text: &str, env: &Value) -> String {
    let Some(values) = markers(env) else {
        return MASK.to_owned();
    };
    crate::redaction::mask_fixture(
        text.as_bytes(),
        values.iter().map(String::as_str),
        text.len(),
    )
}

pub(super) fn safe(text: &str, env: &Value) -> String {
    CREDENTIAL.replace_all(&known(text, env), MASK).into_owned()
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
            outcome::refusal(&body).unwrap_or_else(|| refused(&body))
        };
        let safe = self.acp_diagnostic(message);
        let safe = if safe.is_empty() {
            "Antigravity request failed"
        } else {
            &safe
        };
        let label = if (sign_in || outcome::names_sign_in(&body)) && !outcome::names_sign_in(safe) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_a_turns_secrets_builds_no_masker() {
        let env = json!({"DEMO_TOKEN":"paper-kite", "DEMO_API_KEY":"marker/ink",
            "DEMO_secret":"pencil-green", "OTHER":"show-this"});
        let selected = markers(&env).unwrap();
        assert_eq!(selected.len(), 3);
        assert_eq!(
            safe("paper-kite marker%2Fink pencil-green show-this", &env),
            "[redacted] [redacted] [redacted] show-this"
        );
        let over_limit = json!({"DEMO_TOKEN":"a".repeat(64 * 1024 + 1)});
        assert_eq!(safe("entire diagnostic", &over_limit), MASK);
    }

    #[test]
    fn a_token_inside_tico_github_tokens_is_listed() {
        let grouped = json!([{"token":"paper-kite/blue"}, {}, {"token":null}]);
        let env = json!({"TICO_GITHUB_TOKENS":grouped.to_string()});
        assert_eq!(
            safe("first paper-kite/blue then paper-kite%2Fblue", &env),
            "first [redacted] then [redacted]"
        );
    }

    #[test]
    fn both_github_token_formats_are_masked_in_gits_words() {
        // Deliberately invalid, punctuated paper labels for pattern coverage.
        for prefix in ["ghs_", "ghs_00_", "ya29.", "1//0"] {
            let note = format!("error: {prefix}..paper..kite..blue.. was rejected");
            assert_eq!(safe(&note, &Value::Null), "error: [redacted] was rejected");
        }
    }
}
