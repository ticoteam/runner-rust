//! A loopback claim may name one fixture subscription for this attempt.
//! No credential bytes, environment names, files or refresh instructions.
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

const UNAVAILABLE: &str = "synthetic attempt grant unavailable";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker<'a> {
    synthetic: bool,
    id: &'a str,
    runtime: &'a str,
    kind: &'a str,
    revision: u64,
}

impl Marker<'_> {
    fn matches(&self, attempt: &Value) -> bool {
        self.synthetic
            && self.revision > 0
            && (1..=80).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            && matches!(
                (self.runtime, self.kind),
                ("claude", "claude_login" | "claude_token")
                    | ("codex", "codex_login")
                    | ("antigravity", "antigravity_login")
            )
            && attempt["config"]["runtime"] == self.runtime
            && attempt["config"]
                .get("harness")
                .is_none_or(|harness| harness == self.runtime)
            && attempt["subscriptions"]
                == json!([{"source":"agent", "id":self.id, "runtime":self.runtime,
                    "kind":self.kind, "revision":self.revision}])
    }
}

fn paid(attempt: &Value) -> bool {
    attempt.get("attempt_credential").is_some()
        || attempt
            .get("attempt_credential_required")
            .is_some_and(|required| required != false)
        || attempt["subscriptions"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["source"] == "agent" || row["delivery"] == "model_exit")
        })
}

fn marker(attempt: &Value) -> Option<Marker<'_>> {
    let grant = Marker::deserialize(&attempt["attempt_credential"]).ok()?;
    (attempt["attempt_credential_required"] == true
        && !["token", "credentials", "secret", "secrets"]
            .iter()
            .any(|key| attempt.get(*key).is_some())
        && grant.matches(attempt))
    .then_some(grant)
}

/// Strip unsupported payloads before handoff. Preserve the requirement so
/// subsequent admission cannot accidentally select a computer login.
pub(crate) fn sanitize_for_storage(attempt: &mut Value) {
    if paid(attempt)
        && marker(attempt).is_none()
        && let Some(fields) = attempt.as_object_mut()
    {
        for key in [
            "attempt_credential",
            "subscriptions",
            "token",
            "credentials",
            "secret",
            "secrets",
        ] {
            fields.remove(key);
        }
        fields.insert("attempt_credential_required".into(), Value::Bool(true));
    }
}

/// Project just the fields used by Accounts. Its ordinary admission checks
/// the local revision and reserves a slot on this exact subscription.
pub(super) fn bind(attempt: &Value) -> Result<Option<Value>> {
    if !paid(attempt) {
        return Ok(None);
    }
    let grant = marker(attempt).ok_or_else(|| anyhow::anyhow!(UNAVAILABLE))?;
    ensure!(attempt["id"].is_string(), UNAVAILABLE);
    Ok(Some(json!({
        "id":attempt["id"], "bot":attempt["bot"], "profile":attempt["profile"],
        "computer_logins_v1":attempt["computer_logins_v1"],
        "subscriptions":[{"id":grant.id,"runtime":grant.runtime,"revision":grant.revision}]
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(runtime: &str, kind: &str) -> Value {
        json!({"id":"demo", "config":{"runtime":runtime}, "attempt_credential_required":true,
            "subscriptions":[{"id":"plan","runtime":runtime,"revision":1,
                "kind":kind,"source":"agent"}],
            "attempt_credential":{"id":"plan","runtime":runtime,"revision":1,
                "kind":kind,"synthetic":true}})
    }

    #[test]
    fn only_subscription_identity_reaches_the_account_selector() {
        for (runtime, kind) in [
            ("claude", "claude_token"),
            ("claude", "claude_login"),
            ("codex", "codex_login"),
            ("antigravity", "antigravity_login"),
        ] {
            let mut attempt = claim(runtime, kind);
            sanitize_for_storage(&mut attempt);
            let selected = bind(&attempt).unwrap().unwrap();
            assert!(selected.get("attempt_credential").is_none());
            assert!(
                selected["subscriptions"] == json!([{"id":"plan","runtime":runtime,"revision":1}])
            );
        }
        let mut ordinary = json!({"subscriptions":[{"runtime":"claude","id":"plan","revision":1}]});
        sanitize_for_storage(&mut ordinary);
        assert!(bind(&ordinary).unwrap().is_none());
        assert!(ordinary["subscriptions"][0]["id"] == "plan");
    }

    #[test]
    fn malformed_grant_cannot_become_an_ordinary_claim() {
        for (path, bad) in [
            ("/attempt_credential_required", json!(false)),
            ("/attempt_credential/synthetic", json!("true")),
            ("/attempt_credential/kind", json!("claude_login")),
            ("/attempt_credential/runtime", json!("codex")),
            ("/attempt_credential/revision", json!(2)),
            ("/subscriptions/0/source", json!("company")),
            ("/config/runtime", json!("codex")),
            ("/subscriptions", json!([])),
        ] {
            let mut attempt = claim("claude", "claude_token");
            *attempt.pointer_mut(path).unwrap() = bad;
            assert!(bind(&attempt).is_err(), "{path}");
            sanitize_for_storage(&mut attempt);
            assert!(attempt.get("attempt_credential").is_none());
            assert!(attempt.get("subscriptions").is_none());
            assert!(bind(&attempt).is_err(), "{path}");
        }
        for key in ["shell", "env", "file", "value", "token", "activate"] {
            let mut attempt = claim("codex", "codex_login");
            attempt["attempt_credential"][key] = json!("discard-this-marker");
            sanitize_for_storage(&mut attempt);
            assert!(!attempt.to_string().contains("discard-this-marker"));
            assert!(bind(&attempt).is_err());
        }
    }
}
