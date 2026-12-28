use super::*;
use chrono::{DateTime, Utc};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Default)]
pub(super) struct Stream {
    pub(super) junk: String,
    capabilities: Value,
    options: Value,
    configured: HashSet<String>,
    recover_options: bool,
    replaced: bool,
    message: Option<String>,
    paragraph: bool,
    streamed: bool,
    questions: Vec<String>,
    notice: Option<String>,
    spent: [u64; 3],
}

impl Stream {
    pub(super) fn note(&mut self, text: &str) {
        if self.junk.len() < 2048 {
            if !self.junk.is_empty() {
                self.junk.push('\n');
            }
            self.junk.extend(text.trim().chars().take(1024));
        }
    }
}

fn values(option: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    for item in list(&option["options"]) {
        if let Some(v) = item["value"].as_str() {
            out.push(v);
        } else {
            out.extend(
                list(&item["options"])
                    .iter()
                    .filter_map(|v| v["value"].as_str()),
            );
        }
    }
    out
}

fn can_steer(version: &str) -> bool {
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:agy_acp_server_|v)?([0-9]+)\.([0-9]+)\.[0-9]+").unwrap());
    VERSION.captures(version.trim()).is_some_and(|parts| {
        let major = parts[1].parse::<u64>().unwrap_or(0);
        let minor = parts[2].parse::<u64>().unwrap_or(0);
        (major, minor) >= (1, 5)
    })
}

fn quota_notice(text: &str) -> bool {
    static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^⚠ (?:(?:Individual|Weekly|Third-party) quota reached|",
        r"(?:(?:5-hour|Weekly) (?:third-party )?(?:(?:usage|quota) )?|Third-party (?:usage|quota) |Usage |Quota )limit reached|",
        r"You have exhausted your (?:capacity|quota) on this model|",
        r"Your organization's prepaid balance is insufficient|Your AI credits balance is too low to continue)\b"
    )).unwrap()
    });
    text.len() <= 2048 && !text.trim().contains('\n') && NOTICE.is_match(text.trim())
}

fn reset_time(reason: &str) -> Option<DateTime<Utc>> {
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\bquotaResetTimeStamp"?\s*[:=]\s*"?([0-9T:Z.+-]+)"#).unwrap()
    });
    static WAIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\b(?:(quotaResetDelay|retryDelay)"?\s*[:=]\s*"?|Resets in )([0-9a-z.µμ]+)"#)
            .unwrap()
    });
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{1,9}(?:\.[0-9]{1,9})?)(ms|us|ns|µs|μs|h|m|s)").unwrap()
    });
    let now = Utc::now();
    let latest = now + chrono::Duration::days(8);
    let stamp = TIME
        .captures(reason)
        .and_then(|c| DateTime::parse_from_rfc3339(&c[1]).ok())
        .map(|t| t.to_utc())
        .filter(|t| *t > now && *t <= latest);
    stamp.or_else(|| {
        WAIT.captures_iter(reason)
            .filter_map(|c| {
                let priority = match c.get(1).map(|s| s.as_str()) {
                    Some("quotaResetDelay") => 0,
                    Some("retryDelay") => 1,
                    _ => 2,
                };
                let mut rest = c[2].strip_suffix('.').unwrap_or(&c[2]);
                let mut seconds = 0.0;
                for _ in 0..6 {
                    if rest.is_empty() {
                        break;
                    }
                    let piece = PART.captures(rest)?;
                    let unit = match &piece[2] {
                        "h" => 3600.0,
                        "m" => 60.0,
                        "s" => 1.0,
                        "ms" => 0.001,
                        "ns" => 1e-9,
                        _ => 1e-6,
                    };
                    seconds += unit * piece[1].parse::<f64>().ok()?;
                    rest = &rest[piece[0].len()..];
                }
                if !rest.is_empty() || seconds <= 0.0 || seconds > 691_200.0 {
                    return None;
                }
                let when = now + chrono::Duration::nanoseconds((seconds * 1e9).ceil() as i64);
                Some((priority, when))
            })
            .min_by_key(|(priority, _)| *priority)
            .map(|(_, when)| when)
    })
}

fn refused(reason: &str) -> Value {
    let mut error = failure(reason);
    if error["limit"] == true {
        error["capacity"] = json!(error["capacity"] == true);
        if error["capacity"] == true {
            error["code"] = json!("api_error_529");
        } else if let Some(t) = reset_time(reason) {
            error["resets_at"] = json!(t.to_rfc3339());
        }
    }
    error
}

impl Adapter {
    pub(super) fn acp_begin(&mut self) {
        self.emit("status", json!({"state":"active"}));
        if self.effort().len() > 20
            || !self
                .effort()
                .bytes()
                .all(|n| n.is_ascii_lowercase() || n.is_ascii_digit())
        {
            self.fail(failure("Unsupported Antigravity effort"));
            return;
        }
        if self.connected {
            self.acp_prompt(&self.turn.prompt.clone());
        } else {
            self.request("initialize",json!({"protocolVersion":1,
                "clientCapabilities":{"terminal":false,"fs":{"readTextFile":false,"writeTextFile":false}},
                "clientInfo":{"name":"tico","title":"Tico","version":env!("CARGO_PKG_VERSION")}}));
        }
    }

    pub(super) fn acp_prompt(&mut self, text: &str) {
        self.request(
            "session/prompt",
            json!({"sessionId":self.thread,"prompt":[{"type":"text","text":text}]}),
        );
    }

    fn acp_open(&mut self) {
        let caps = &self.turn.acp.capabilities;
        // The pinned harness declares no remote transports. Even an agent
        // advertising HTTP cannot add a server here. No stdio helper is run.
        let mut params = json!({"cwd":self.setting("cwd","."),"mcpServers":[]});
        if caps["sessionCapabilities"]["additionalDirectories"].is_object()
            && let Some(dir) = self.settings["company_skills"]
                .as_str()
                .filter(|s| !s.is_empty())
        {
            params["additionalDirectories"] = json!([dir]);
        }
        let method = if self.thread.is_none() {
            "session/new"
        } else if caps["sessionCapabilities"]["resume"].is_object() {
            "session/resume"
        } else if caps["loadSession"] == true {
            "session/load"
        } else if self.settings["require_existing_session"] == true {
            self.fail(failure("Antigravity cannot resume this session"));
            return;
        } else {
            self.turn.acp.replaced = true;
            self.thread = None;
            self.confirmed = false;
            "session/new"
        };
        if self.thread.is_some() {
            params["sessionId"] = json!(self.thread);
        }
        self.request(method, params);
    }

    fn acp_configure(&mut self, response: &Value, resumed: bool) {
        let unconfirmed = "Antigravity did not confirm the resumed session's model and effort";
        if response["configOptions"].is_array() {
            self.turn.acp.options = response["configOptions"].clone();
        } else if self.turn.acp.recover_options {
            self.fail(failure(unconfirmed));
            return;
        }
        let mut effort = self.effort().to_owned();
        if effort.is_empty() {
            effort = "high".into();
        }
        let requested = self.setting("model", "gemini-4-neon");
        let model = requested
            .rsplit_once('-')
            .filter(|(_, level)| {
                *level == effort
                    || matches!(
                        *level,
                        "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    )
            })
            .map_or(requested, |(base, _)| base)
            .to_owned();
        let menu = self.turn.acp.options.clone();
        let options = list(&menu);
        let model_menu = options.iter().find(|o| o["id"] == "model");
        let thinking = options.iter().find(|o| o["category"] == "thought_level");
        if resumed && model_menu.is_none() {
            self.turn.acp.recover_options = true;
            self.request(
                "session/set_config_option",
                json!({"sessionId":self.thread,"configId":"model","value":model}),
            );
            return;
        }
        if self.turn.acp.recover_options && model_menu.is_none() {
            self.fail(failure(unconfirmed));
            return;
        }
        for option in [model_menu, thinking].into_iter().flatten() {
            let key = string(&option["id"]);
            let offered = values(option);
            let want = if key == "model" {
                if offered.contains(&model.as_str()) {
                    model.clone()
                } else {
                    format!("{model}-{effort}")
                }
            } else {
                effort.clone()
            };
            if !offered.contains(&want.as_str()) {
                if key == "model" {
                    self.fail(failure("Antigravity model unavailable for this session"));
                    return;
                }
                continue;
            }
            if option["currentValue"] != want && self.turn.acp.configured.insert(key.to_owned()) {
                self.request(
                    "session/set_config_option",
                    json!({"sessionId":self.thread,"configId":key,"value":want}),
                );
                return;
            }
        }
        if self.turn.acp.recover_options {
            let selected = model_menu
                .map(|m| string(&m["currentValue"]))
                .unwrap_or_default();
            let level = thinking
                .map(|m| string(&m["currentValue"]))
                .unwrap_or_default();
            if selected != format!("{model}-{effort}") && (selected != model || level != effort) {
                self.fail(failure(unconfirmed));
                return;
            }
        }
        self.connected = true;
        let prompt = if self.turn.acp.replaced {
            self.setting("full_prompt", &self.turn.prompt).to_owned()
        } else {
            self.turn.prompt.clone()
        };
        self.acp_prompt(&prompt);
    }

    pub(super) fn acp_receive(&mut self, frame: &Value) {
        if let Some(method) = frame["method"].as_str() {
            let p = &frame["params"];
            let current = self.connected && self.thread_id() == p["sessionId"].as_str();
            if !frame["id"].is_null() {
                self.acp_answer(
                    &frame["id"],
                    method,
                    p,
                    current && self.turn.interrupt.is_none(),
                );
            } else if current && method == "session/update" && self.turn.interrupt.is_none() {
                self.acp_update(&p["update"]);
            }
            return;
        }
        let Some(key) = frame["id"].as_u64() else {
            return;
        };
        let Some(method) = self.pending.remove(&key) else {
            return;
        };
        let r = &frame["result"];
        if self.turn.interrupt.is_some() {
            self.finish(json!({"status":"interrupted"}));
            return;
        }
        if let Some(error) = frame.get("error").filter(|e| !e.is_null()) {
            let reason = error["message"]
                .as_str()
                .unwrap_or("Antigravity request failed");
            let details = refused(reason);
            if matches!(method, "session/load" | "session/resume")
                && self.settings["require_existing_session"] != true
                && details["class"] == "provider_error"
            {
                self.turn.acp.replaced = true;
                self.thread = None;
                self.confirmed = false;
                self.acp_open();
            } else {
                self.fail(details);
            }
            return;
        }
        match method {
            "initialize" => {
                self.acp_steers = can_steer(string(&r["agentInfo"]["version"]));
                self.turn.acp.capabilities = r["agentCapabilities"].clone();
                self.request(
                    "authenticate",
                    json!({"methodId":self.setting("auth_method","oauth-personal")}),
                );
            }
            "authenticate" => self.acp_open(),
            "session/new" | "session/load" | "session/resume" => {
                if method == "session/new"
                    && let Some(sid) = r["sessionId"].as_str().filter(|s| {
                        !s.is_empty()
                            && s.len() <= 128
                            && s.bytes()
                                .all(|n| n.is_ascii_alphanumeric() || matches!(n, b'-' | b'_'))
                    })
                {
                    self.thread = Some(sid.to_owned());
                }
                if self.thread.is_none() {
                    self.fail(failure("Antigravity returned no session id"));
                    return;
                }
                self.acp_configure(r, method != "session/new");
            }
            "session/set_config_option" => self.acp_configure(r, false),
            "session/prompt" => self.acp_result(r),
            _ => {}
        }
    }

    fn acp_answer(&mut self, request: &Value, method: &str, params: &Value, current: bool) {
        let call = &params["toolCall"];
        let options = list(&params["options"]);
        let question = string(&call["toolCallId"]).starts_with("interaction_");
        let result = match method {
            "session/request_permission" => {
                let allow = options
                    .iter()
                    .find(|v| v["kind"] == "allow_once")
                    .filter(|v| !string(&v["optionId"]).trim().is_empty());
                if current && question {
                    let title = string(&call["title"]).trim();
                    let title = if title.is_empty() {
                        "Choose an option."
                    } else {
                        title
                    };
                    let names = options
                        .iter()
                        .map(|v| {
                            v["name"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(string(&v["optionId"]))
                        })
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let choices = if names.is_empty() {
                        String::new()
                    } else {
                        format!(" (choices: {names})")
                    };
                    self.acp_question(&format!("{title}{choices}"));
                }
                if let Some(choice) = allow.filter(|_| current && !question) {
                    json!({"outcome":{"outcome":"selected","optionId":choice["optionId"]}})
                } else {
                    json!({"outcome":{"outcome":"cancelled"}})
                }
            }
            "elicitation/create" | "session/elicitation" => {
                if current
                    || (self.connected
                        && params["sessionId"].is_null()
                        && self.turn.interrupt.is_none())
                {
                    let titles = params["requestedSchema"]["properties"]
                        .as_object()
                        .into_iter()
                        .flat_map(|map| map.values())
                        .map(|field| string(&field["title"]).trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    self.acp_question(if titles.is_empty() {
                        string(&params["message"]).trim()
                    } else {
                        &titles
                    });
                }
                json!({"action":"cancel"})
            }
            _ => {
                self.write(json!({"jsonrpc":"2.0","id":request,"error":{"code":-32601,"message":"unsupported client request"}}));
                return;
            }
        };
        self.write(json!({"jsonrpc":"2.0","id":request,"result":result}));
    }

    fn acp_question(&mut self, asked: &str) {
        let question: String = if asked.is_empty() {
            "Choose an option."
        } else {
            asked
        }
        .chars()
        .take(500)
        .collect();
        let note = format!(
            "Antigravity asked a question during the run that no one could answer, so it was cancelled: {}. Ask it on the task to get an answer.",
            question.trim_end().trim_end_matches('.')
        );
        let prefix = if self.turn.acp.streamed { "\n\n" } else { "" };
        self.emit(
            "delta",
            json!({"delta_kind":"text","text":format!("{prefix}{note}")}),
        );
        self.turn.acp.questions.push(note);
        self.turn.acp.paragraph = true;
        self.turn.acp.streamed = true;
    }

    fn acp_update(&mut self, update: &Value) {
        let text = string(&update["content"]["text"]);
        match string(&update["sessionUpdate"]) {
            "agent_message_chunk" if !text.is_empty() => {
                if quota_notice(text) {
                    self.turn.acp.notice = Some(text.to_owned());
                    return;
                }
                if text.trim().is_empty()
                    && let Some(notice) = &mut self.turn.acp.notice
                {
                    if notice.len() < 4096 {
                        notice.extend(text.chars().take(2048));
                    }
                    return;
                }
                let s = &mut self.turn.acp;
                if let Some(mid) = update["messageId"].as_str().filter(|m| !m.is_empty()) {
                    if s.message.as_deref().is_some_and(|m| m != mid) {
                        s.paragraph = true;
                        self.turn.reply.clear();
                    }
                    s.message = Some(mid.to_owned());
                }
                let notice = s.notice.take();
                for chunk in notice.as_deref().into_iter().chain([text]) {
                    let s = &mut self.turn.acp;
                    let piece = if s.streamed && s.paragraph {
                        format!("\n\n{}", chunk.trim_start())
                    } else {
                        chunk.to_owned()
                    };
                    s.paragraph = false;
                    s.streamed = true;
                    self.turn.reply.push_str(&piece);
                    self.emit("delta", json!({"delta_kind":"text","text":piece}));
                }
            }
            "agent_thought_chunk" if !text.is_empty() => {
                self.emit("delta", json!({"delta_kind":"thought","text":text}))
            }
            "tool_call" | "tool_call_update" => {
                let key = &update["toolCallId"];
                if key.is_null() || self.turn.seen.insert(key.to_string()) {
                    self.turn.reply.clear();
                    self.turn.acp.paragraph = true;
                    let name = update["kind"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("tool");
                    self.emit(
                        "tool",
                        json!({"tool":name,"item_id":key,"status":"started"}),
                    );
                }
            }
            "plan" => {}
            _ => return,
        }
        self.confirmed = true;
    }

    fn acp_result(&mut self, result: &Value) {
        if !result.is_object() {
            self.fail(failure("Antigravity answered without a result"));
            return;
        }
        let usage = &result["usage"];
        for (total, key) in
            self.turn
                .acp
                .spent
                .iter_mut()
                .zip(["inputTokens", "cachedReadTokens", "outputTokens"])
        {
            *total = total.saturating_add(count(&usage[key]));
        }
        if self.pending.values().any(|v| *v == "session/prompt") {
            return;
        }
        let [plain, cached, output] = self.turn.acp.spent;
        let input = plain.saturating_add(cached);
        let total = input.saturating_add(output);
        if total > 0 {
            self.emit(
                "tokens",
                json!({"input":input,"cached":cached,"output":output,"total":total,
                "usage":{"input":input,"cached":cached,"output":output}}),
            );
        }
        let stop = string(&result["stopReason"]);
        if matches!(stop, "error" | "max_tokens" | "max_turn_requests") {
            let reason = match stop {
                "max_tokens" => "the answer reached the model's output token limit",
                "max_turn_requests" => "the turn reached its limit of model requests",
                _ => "error",
            };
            self.fail(failure(&format!("Antigravity stopped: {reason}")));
        } else if self.turn.acp.notice.is_some() || stop == "refusal" {
            let mut fields = refused(
                "Antigravity usage limit: you have reached your Antigravity quota for this period (QUOTA_EXHAUSTED)",
            );
            if let Some(reset) = self.turn.acp.notice.as_deref().and_then(reset_time) {
                fields["resets_at"] = json!(reset.to_rfc3339());
            }
            self.fail(fields);
        } else {
            self.confirmed = true;
            self.turn.reply = std::iter::once(self.turn.reply.trim())
                .chain(self.turn.acp.questions.iter().map(String::as_str))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            self.emit("message", json!({"text":self.turn.reply,"final":true}));
            self.finish(
                json!({"status":if stop == "cancelled" {"interrupted"} else {"completed"}}),
            );
        }
    }
}
