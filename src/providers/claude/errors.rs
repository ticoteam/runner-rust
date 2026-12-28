//! Interpret Claude's own failures before adding guidance for the operator.
use super::{Value, failure, json, list, string};
use regex::Regex;
use std::sync::LazyLock;

const ROOT: &str =
    "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons";
const STATUS: &str = "tico-runner --reap: could not open status file ";
const QUOTA: &str = "Disk quota exceeded";

/// Only offsets into fixed strings and flags cross stderr read boundaries.
/// In particular, never store the path in a status-file error.
#[derive(Clone, Copy, Default)]
pub(crate) struct ClaudeStderr {
    seen: bool,
    root: usize,
    status: usize,
    quota: usize,
    open_failed: bool,
    disk_full: bool,
}

impl ClaudeStderr {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.seen |= !bytes.is_empty();
        for &byte in bytes {
            if self.root == ROOT.len() {
                break;
            }
            if ROOT.as_bytes()[self.root] == byte {
                self.root += 1;
            } else {
                self.root = usize::from(byte == b'-');
            }
            if byte == b'\n' {
                self.status = 0;
                self.quota = 0;
            } else if self.status == STATUS.len() {
                if QUOTA.as_bytes()[self.quota] == byte {
                    self.quota += 1;
                    if self.quota == QUOTA.len() {
                        self.disk_full = true;
                        self.quota = 0;
                    }
                } else {
                    self.quota = usize::from(byte == b'D');
                }
            } else if STATUS.as_bytes().get(self.status) == Some(&byte) {
                self.status += 1;
                self.open_failed |= self.status == STATUS.len();
            } else {
                // No later byte on this line can begin a reaper diagnostic.
                self.status = STATUS.len() + 1;
            }
        }
    }

    pub(super) fn failure(self, code: i32) -> Value {
        let mut fields = json!({"class":"provider_error","limit":false});
        let reason = if self.root == ROOT.len() {
            "Claude Code will not run a turn in bypass permission mode as root: run the Tico runner as a user other than root".to_owned()
        } else if code == 2 && self.open_failed {
            let mut detail = format!("{STATUS}[redacted]");
            if self.disk_full {
                detail.push_str(": Disk quota exceeded");
            }
            fields["process_exit_detail"] = json!(detail);
            detail
        } else if !self.seen {
            format!("claude exited {code}")
        } else if code < 0 {
            format!("Process exited (signal {})", code.unsigned_abs())
        } else {
            format!("Process exited (exit code {code})")
        };
        fields["error"] = json!(reason);
        if code != 0 {
            fields["process_exit"] = json!(true);
            fields["exit_code"] = json!(code);
        }
        fields
    }
}

type Version = [u64; 3];

fn version(raw: &str) -> Option<Version> {
    let mut parts = raw.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn refused(line: &str) -> Option<(Version, Version)> {
    let rest = line.strip_prefix("API Error: 400 Claude Code ")?;
    let (used, rest) = rest.split_once(" does not support this model; version ")?;
    let (needed, _) = rest.split_once(" or newer is required.")?;
    Some((version(used)?, version(needed)?))
}

fn dotted([major, minor, patch]: Version) -> String {
    format!("{major}.{minor}.{patch}")
}

fn guidance(message: &str, installed: &str) -> Option<String> {
    let message = message.trim();
    let (used, needed) = message.lines().find_map(refused)?;
    let reported = dotted(used);
    let help = if let Some(local) = crate::providers::claude_models::own_version(installed)
        && local >= needed
        && local > used
    {
        format!(
            "This computer runs Claude Code {}, but the refusal names Claude Code {reported}. An API endpoint or a proxy may have rewritten the version. Updating Claude Code will not fix that.",
            dotted(local)
        )
    } else {
        format!(
            "Update Claude Code on this computer: version {reported} cannot run this model, which needs {} or newer.",
            dotted(needed)
        )
    };
    Some(format!("{help} Claude Code said: {message}"))
}

fn message(result: &Value) -> String {
    let errors = list(&result["errors"]);
    if !errors.is_empty() {
        return errors
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join("; ");
    }
    ["result", "subtype"]
        .iter()
        .map(|&key| string(&result[key]))
        .find(|s| !s.is_empty())
        .unwrap_or("Claude turn failed")
        .to_owned()
}

pub(super) fn missing_session(result: &Value) -> bool {
    message(result).starts_with("No conversation found with session ID")
}

fn reset_seconds(text: &str) -> Option<i64> {
    static DELAY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\(reset after (?:([0-9]+)h ?)?(?:([0-9]+)m ?)?(?:([0-9]+)s)?\)").unwrap()
    });
    let parts = DELAY.captures(text)?;
    let mut seconds = 0_i64;
    for (i, unit) in [(1, 3600), (2, 60), (3, 1)] {
        if let Some(part) = parts.get(i) {
            let value = part.as_str().parse::<i64>().ok()?;
            seconds = seconds.checked_add(value.checked_mul(unit)?)?;
        }
    }
    (1..=8 * 86400).contains(&seconds).then_some(seconds)
}

/// `rejected` is a structured quota refusal seen earlier in the turn. It only
/// decides the class when the result reports no status of its own.
pub(super) fn result_failure(result: &Value, rejected: bool) -> Value {
    let error = message(result);
    let text = result["result"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&error);
    let status = result["api_error_status"].as_u64();
    let terminal = string(&result["terminal_reason"]);
    let gateway = status == Some(503)
        && terminal == "api_error"
        && text.contains("[429]")
        && text.contains("\"rate_limit_error\"");
    let mut fields = failure(&error);
    if status == Some(413)
        || fields["code"] == "request_too_large"
        || (text != error && failure(text)["code"] == "request_too_large")
    {
        return json!({"error":error,"class":"validation_error","code":"request_too_large",
            "limit":false,"retryable":false});
    }
    let limit_status = if gateway || (rejected && status.is_none()) {
        Some(429)
    } else {
        status
    };
    if let Some(status @ (402 | 429 | 529)) = limit_status {
        fields = json!({"error":error,"class":"usage_limit","code":format!("api_error_{status}"),
            "limit":true,"retryable":true});
        if status == 529 {
            fields["capacity"] = json!(true);
        } else if status == 429
            && let Some(delay) = reset_seconds(text).or_else(|| reset_seconds(&error))
        {
            fields["resets_at"] = super::iso(&json!(chrono::Utc::now().timestamp() + delay));
        }
    } else if status == Some(400) && refused(text).is_some() {
        fields = json!({"error":error,"class":"validation_error","code":"unsupported_version",
            "limit":false,"retryable":false});
    } else if fields["code"].is_null() {
        if let Some(status) = status {
            fields["code"] = json!(format!("api_error_{status}"));
        } else if !terminal.is_empty() {
            fields["code"] = json!(terminal);
        }
    }
    fields
}

fn refresh(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "failed to refresh oauth token",
        "another claude code process is refreshing",
        "exited mid-refresh",
        "oauth_refresh_lock",
        "lock_busy",
        "lock_timeout",
        "unexpected status 401 unauthorized",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

pub(super) fn annotate(fields: &mut Value, installed: &str, auth_failed: bool) {
    let text = string(&fields["error"]);
    let retry = refresh(text) && fields["auth_rejected"] != true;
    if let Some(help) = guidance(text, installed) {
        fields["error"] = json!(help);
    }
    if auth_failed && !retry && fields["code"] != "request_too_large" {
        *fields = json!({"error":fields["error"],"class":"permission_error",
            "code":"authentication_failed","limit":false,"retryable":false,"auth_rejected":true});
    }
    fields["auth_retry"] = json!(retry && fields["retryable"] != false);
}
