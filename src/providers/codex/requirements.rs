//! Managed requirements can forbid the approval policy or sandbox that every
//! request here asks for. Asking again cannot help, so the first refusal
//! settles the turn. Only the setting and the name of its value are repeated.
//! A sandbox value can also list private paths.
use super::*;

const REFUSED: &str = "` is not in the allowed set ";

/// The refused setting and the bare name of the value.
fn refused(text: &str) -> Option<(&'static str, &str)> {
    for (field, setting) in [
        ("approval_policy", "approval policy"),
        ("sandbox_mode", "sandbox mode"),
    ] {
        let lead = format!("invalid value for `{field}`: `");
        for (at, _) in text.match_indices(lead.as_str()) {
            let Some((value, _)) = text[at + lead.len()..].split_once(REFUSED) else {
                continue;
            };
            let end = value
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(value.len());
            let (name, data) = value.split_at(end);
            let known = data.is_empty()
                || data.starts_with('(') && data.ends_with(')')
                || data.starts_with(" {") && data.ends_with('}');
            if known && (1..=32).contains(&name.len()) {
                return Some((setting, name));
            }
        }
    }
    None
}

impl Adapter {
    /// Why managed requirements refused the latest turn or its thread. The
    /// session-opening path drops events, so its caller reads this instead.
    pub fn codex_requirement(&self) -> Option<&str> {
        self.codex.requirement.as_deref()
    }

    /// Settle the turn if this answer is a managed refusal. A resume is not
    /// tried again or replaced: a new thread would ask for the same settings
    /// and the saved one would be lost.
    pub(super) fn codex_requirement_refused(&mut self, method: &str, error: &Value) -> bool {
        let opening = matches!(method, "thread/start" | "thread/resume" | "thread/fork");
        if !opening && !matches!(method, "turn/start" | "review/start" | "thread/goal/set") {
            return false;
        }
        let found = [&error["message"], &error["additionalDetails"], error]
            .into_iter()
            .filter_map(Value::as_str)
            .find_map(|text| Some((text, refused(text)?)));
        let Some((text, (setting, name))) = found else {
            return false;
        };
        let reason = format!(
            "Codex could not start because its managed requirements on this computer do not allow \
             the {setting} `{name}`, which this runner needs. Ask the person who manages Codex to \
             allow it in requirements.toml or in the ChatGPT workspace policy. You can also use \
             another computer or model for this bot."
        );
        // Withdraw an unfinished task goal so that a later attempt sets it
        // again. For a managed refusal this never asks for a plain turn.
        self.goal_fallback(&json!({"error":text}));
        // The server answered, so a pending capacity retry is not in doubt.
        self.turn.capacity = capacity::Retry::None;
        if opening {
            // No thread opened. Ignore anything else this process says.
            self.codex.refusal = Some(reason.clone());
        }
        self.codex.requirement = Some(reason.clone());
        self.fail(
            json!({"error":reason,"limit":false,"class":"validation_error",
            "code":"codex_requirements","retryable":false}),
        );
        true
    }
}
