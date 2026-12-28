//! Decide what ended an Antigravity turn: a spent quota, a busy model, a
//! sign-in, an account to verify, a lost answer or a broken stream. Only
//! provider evidence is read here, never reply text or tool output.
use super::*;
use chrono::SecondsFormat;

/// The CLI prints this instead of a frame when it wants a browser. Any
/// other line containing a link is an ordinary banner.
const SIGN_IN_PROMPT: &str = "Open the following link to authenticate the ACP server: ";
const VERIFY: &str = concat!(
    "Authentication required: verify the Google account Antigravity signs in with, ",
    "then retry this turn (VALIDATION_REQUIRED)"
);
const SKIPPED_LINES: usize = 100;
const DETAIL: usize = 1000;
const LINK: usize = 2048;

static QUOTA_REASON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\breason"?\s{0,8}:\s{0,8}"?QUOTA_EXHAUSTED\b"#).unwrap());

struct ApiError<'a> {
    code: &'a str,
    status: &'a str,
    message: &'a str,
}

impl ApiError<'_> {
    fn exhausted(&self) -> bool {
        self.code == "429" || self.status == "RESOURCE_EXHAUSTED"
    }
}

fn api_error(text: &str) -> Option<ApiError<'_>> {
    // The harness and the account API render the same three fields differently.
    static SHAPES: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
            r"(?s)Error (?P<code>[0-9]{3}), Message: (?P<message>.+?), Status: (?P<status>[A-Z_]+|[0-9]{3}[^,\n]*)",
            r"(?:^|[^A-Z_])(?P<status>[A-Z_]+) \(code (?P<code>[0-9]{3})\): (?P<message>[^\x00-\x1f\x7f]+)",
        ]
        .map(|shape| Regex::new(shape).unwrap())
    });
    let found = SHAPES.iter().find_map(|shape| shape.captures(text))?;
    let field = |name| found.name(name).map_or("", |part| part.as_str());
    Some(ApiError {
        code: field("code"),
        status: field("status"),
        message: field("message"),
    })
}

/// A busy model recovers in minutes. Any mention of a quota or a reset
/// makes it the login's own limit instead.
fn busy(text: &str) -> bool {
    static CAPACITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)model is at capacity|no capacity available|\boverloaded(?:_error)?\b|",
            r"\b(?:code|status|http) 503\b|(?:retry|try again) (?:after|in) [0-9.]+ ?s(?:ec|\b)"
        ))
        .unwrap()
    });
    static LOGIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)quota|(?:usage|session|weekly|monthly|spend|spending) limit|billing|out_of_credit|\bresets?\b",
        )
        .unwrap()
    });
    CAPACITY.is_match(text) && !LOGIN.is_match(text)
}

/// Whole seconds, rounded up so that a retry is never early.
pub(super) fn stamp(at: DateTime<Utc>) -> String {
    let second = at.timestamp() + i64::from(at.timestamp_subsec_nanos() > 0);
    DateTime::from_timestamp(second, 0)
        .unwrap_or(at)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn limited(error: &str, reset: Option<DateTime<Utc>>) -> Value {
    let mut fields = json!({"error":error,"limit":true,"class":"usage_limit",
        "code":"api_error_429","capacity":false,"retryable":true});
    if let Some(at) = reset {
        fields["resets_at"] = json!(stamp(at));
    }
    fields
}

pub(super) fn quota(reset: Option<DateTime<Utc>>) -> Value {
    let mut error = concat!(
        "Antigravity usage limit: you have reached your Antigravity quota ",
        "for this period (QUOTA_EXHAUSTED)"
    )
    .to_owned();
    if let Some(at) = reset {
        error.push_str(&format!("; it resets at {}", stamp(at)));
    }
    limited(&error, reset)
}

/// Only 429 and 401 say something about the login. Everything else stays
/// an unclassified failure, so it cannot hold a shared account.
fn classified(api: &ApiError, raw: &str, error: &str) -> Option<Value> {
    if api.exhausted() {
        return Some(if busy(raw) {
            json!({"error":error,"limit":true,"class":"usage_limit",
                "code":"api_error_529","capacity":true,"retryable":true})
        } else {
            limited(error, reset_time(raw))
        });
    }
    (api.code == "401" || api.status == "UNAUTHENTICATED").then(|| {
        json!({"error":error,"limit":false,"class":"permission_error",
            "code":"api_error_401","retryable":false})
    })
}

fn plain(error: &str) -> Value {
    let mut fields = json!({"error":error,"limit":is_limit(error)});
    if fields["limit"] == true && busy(error) {
        fields["capacity"] = json!(true);
    }
    fields
}

/// Structured evidence in a refused request. The caller words the error.
pub(super) fn refusal(body: &str) -> Option<Value> {
    if QUOTA_REASON.is_match(body) {
        return Some(limited("", reset_time(body)));
    }
    api_error(body).and_then(|api| classified(&api, body, ""))
}

pub(super) fn names_sign_in(text: &str) -> bool {
    static WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\bauthentication required\b|please sign in to view available models|",
            r"invalid authentication credentials|\bnot logged in\b"
        ))
        .unwrap()
    });
    WORDS.is_match(text)
}

fn google_link(link: &str) -> bool {
    link.len() <= LINK
        && !link.contains(|c: char| c.is_whitespace() || c.is_control())
        && reqwest::Url::parse(link).is_ok_and(|url| {
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| host == "google.com" || host.ends_with(".google.com"))
        })
}

/// The account must be verified by a person. The string is the link to
/// follow, or empty when the refusal carries none on a Google host.
fn verification(text: &str) -> Option<String> {
    static BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\{\s*"error"\s*:"#).unwrap());
    BODY.find_iter(text).find_map(|start| {
        // Parse one value and ignore the stack trace printed after it.
        let body = serde_json::Deserializer::from_str(&text[start.start()..])
            .into_iter::<Value>()
            .next()?
            .ok()?;
        let error = &body["error"];
        if error["code"] != 403 || error["status"] != "PERMISSION_DENIED" {
            return None;
        }
        let info = list(&error["details"]).iter().find(|row| {
            row["@type"] == "type.googleapis.com/google.rpc.ErrorInfo"
                && row["domain"] == "cloudcode-pa.googleapis.com"
                && row["reason"] == "VALIDATION_REQUIRED"
        })?;
        let link = info["metadata"]["validation_url"].as_str();
        let link = link.filter(|link| google_link(link));
        Some(link.unwrap_or_default().to_owned())
    })
}

/// A 404 after the model answered means the answer was lost on its way.
/// Before any answer it means that the account cannot use the model.
pub(super) fn lost_answer(step: &steps::Step) -> bool {
    step.answered && api_error(&step.text).is_some_and(|api| api.code == "404")
}

impl Adapter {
    pub(super) fn acp_step(&self) -> Option<steps::Step> {
        self.turn.acp.log.as_ref().and_then(steps::Log::error)
    }

    /// Ask once per turn for the lost answer, in the same conversation.
    pub(super) fn acp_continue(&mut self) -> bool {
        let state = &mut self.turn.acp;
        if !self.connected || state.continued {
            return false;
        }
        state.continued = true;
        state.owed = state.spent;
        state.paragraph = true;
        if let Some(log) = &mut state.log {
            log.checkpoint();
        }
        self.acp_prompt("continue");
        self.turn.acp.watch.heard();
        true
    }

    pub(super) fn acp_step_failed(&mut self, step: &steps::Step, refused: bool) {
        let text = step.text.as_str();
        if QUOTA_REASON.is_match(text) {
            return self.fail(quota(reset_time(text)));
        }
        if steps::invalid_signature(text) {
            return self.acp_forget();
        }
        if let Some(link) = verification(text) {
            // A masked link leads nowhere, so send none in its place.
            let whole = diagnostics::known(&link, &self.settings["env"]) == link;
            return self.fail(json!({"error":VERIFY,"limit":false,"auth_rejected":true,
                "verify_url":if whole { link.as_str() } else { "" }}));
        }
        let api = api_error(text);
        if refused && api.as_ref().is_none_or(ApiError::exhausted) {
            return self.fail(quota(reset_time(text)));
        }
        let Some(api) = api else {
            return self.fail(plain("Antigravity stopped this turn because of an error"));
        };
        let unknown = if api.code == "404" && !step.answered && !self.turn.acp.continued {
            "the model is unknown or not allowed for this account: "
        } else {
            ""
        };
        let clip = |part: &str, most| {
            self.acp_diagnostic(part.trim())
                .chars()
                .take(most)
                .collect::<String>()
        };
        let error = format!(
            "Antigravity stopped this turn: HTTP {} {}: {unknown}{}",
            api.code,
            clip(api.status, 300),
            clip(api.message, DETAIL)
        );
        let mut fields = classified(&api, text, &error).unwrap_or_else(|| plain(&error));
        if let Some(at) = fields["resets_at"].as_str().map(str::to_owned) {
            fields["error"] = json!(format!("{error}; it resets at {at}"));
        }
        self.fail(fields);
    }

    /// Stdout that is not a frame. The sign-in prompt ends a Google account
    /// turn because no one is there to open it. Other sign-in methods skip
    /// it. The link itself is never kept.
    pub(in crate::providers) fn acp_banner(&mut self, line: &str) {
        let running = self.turn.interrupt.is_none();
        if line.starts_with(SIGN_IN_PROMPT) {
            if running && self.setting("auth_method", "oauth-personal") == "oauth-personal" {
                self.acp_cut(
                    "Authentication required: Antigravity asked for a Google sign-in in a browser",
                );
            }
            return;
        }
        self.turn.acp.skipped += 1;
        if self.turn.acp.skipped > SKIPPED_LINES {
            if running {
                self.acp_cut("too many lines that are not JSON");
            }
            return;
        }
        let safe = self.acp_diagnostic(line);
        self.turn.acp.note(&safe);
    }

    fn acp_cut(&mut self, why: &str) {
        let fields = self.acp_closed(&format!("Antigravity stream failed: {why}"), "");
        if self.connected {
            self.fail(fields);
        } else {
            // Setup keeps the cause of a rejected selection for the driver.
            self.reject_selection(fields);
        }
        self.pending.clear();
        self.connected = false;
        self.out.extend([Effect::Close, Effect::Terminate]);
    }

    /// The process went away during a turn. Only the CLI's own `Error:`
    /// line can classify the login. A line from a child tool cannot.
    pub(in crate::providers) fn acp_exit(&self, code: i32, stderr: &str) -> Value {
        let mut fields = self.acp_closed(&format!("Process exited (exit code {code})"), stderr);
        if code != 0 {
            fields["exit_code"] = json!(code);
            fields["process_exit"] = json!(true);
        }
        fields
    }

    fn acp_closed(&self, reason: &str, stderr: &str) -> Value {
        let stderr = self.acp_diagnostic(stderr);
        let said: Vec<_> = self
            .turn
            .acp
            .junk
            .lines()
            .chain(stderr.lines())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let mut error = reason.to_owned();
        if !said.is_empty() {
            let detail = said.join("\n");
            let skip = detail.chars().count().saturating_sub(DETAIL);
            error.push_str(": ");
            error.extend(detail.chars().skip(skip));
        }
        // The last such line decides, with the response body printed below it.
        said.iter()
            .enumerate()
            .rev()
            .find_map(|(at, line)| {
                let api = api_error(line.strip_prefix("Error:")?.trim())?;
                Some(classified(&api, &said[at..].join("\n"), &error))
            })
            .flatten()
            .unwrap_or_else(|| plain(&error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_google_host_is_passed_on_for_verification() {
        let body = |link: &str, reason: &str, domain: &str| {
            json!({"error":{"code":403,"status":"PERMISSION_DENIED","message":"open { brace",
                "details":[{"@type":"type.googleapis.com/google.rpc.Help"},
                    {"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":reason,
                        "domain":domain,"metadata":{"validation_url":link}}]}})
        };
        let (reason, domain) = ("VALIDATION_REQUIRED", "cloudcode-pa.googleapis.com");
        let good = "https://accounts.google.com/fixture?step=1";
        let other = json!({"error":{"code":500,"message":"a } in { text"}});
        for text in [
            format!("{:#}\ngoroutine 1", body(good, reason, domain)),
            format!("{other} then {}", body(good, reason, domain)),
        ] {
            assert_eq!(verification(&text).as_deref(), Some(good));
        }
        for link in [
            "",
            "https://accounts.google.com.fixture.example/a",
            "https://fixture.example@accounts.google.com/a",
            r"https://fixture.example\.google.com/a",
            "https://fixture.example%2F.google.com/a",
            "https://accounts.google.com:444/a",
            "http://accounts.google.com/a",
            "https://accounts.google.com/a b",
            "javascript:void",
        ] {
            let text = body(link, reason, domain).to_string();
            assert_eq!(verification(&text).as_deref(), Some(""), "{link}");
        }
        let whole = body(good, reason, domain).to_string();
        for text in [
            body(good, "SCOPE_INSUFFICIENT", domain).to_string(),
            body(good, reason, "other.googleapis.com").to_string(),
            whole.replace("403", "401"),
            whole[..whole.len() / 2].to_owned(),
            "Error 403, Message: Denied., Status: PERMISSION_DENIED".to_owned(),
        ] {
            assert!(verification(&text).is_none(), "{text}");
        }
    }

    #[test]
    fn capacity_words_yield_to_a_quota_or_reset() {
        for (text, code) in [
            ("Selected model is at capacity.", "api_error_529"),
            (
                "Selected model is at capacity. retryDelay:42s",
                "api_error_529",
            ),
            (
                "You have exhausted your capacity on this model.",
                "api_error_429",
            ),
            ("Model is at capacity. Resets in 2h.", "api_error_429"),
        ] {
            let body = format!("RESOURCE_EXHAUSTED (code 429): {text}");
            let fields = refusal(&body).unwrap();
            assert_eq!(fields["code"], code, "{text}");
            assert_eq!(fields["capacity"], code == "api_error_529");
        }
        for text in [
            "UNAVAILABLE (code 503): The model is overloaded.",
            "NOT_FOUND (code 404): Missing.",
            "ordinary refusal",
        ] {
            assert!(refusal(text).is_none(), "{text}");
        }
    }
}
