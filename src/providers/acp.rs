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

fn refused(reason: &str) -> Value {
    static TIME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"quotaResetTimeStamp[:=]\s*([0-9T:Z.+-]+)").unwrap());
    static WAIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"quotaResetDelay[:=]\s*([0-9]+)").unwrap());
    let mut error = failure(reason);
    if error["limit"] == true {
        error["capacity"] = json!(error["capacity"] == true);
        let now = Utc::now();
        let reset = TIME
            .captures(reason)
            .and_then(|m| DateTime::parse_from_rfc3339(&m[1]).ok())
            .map(|d| d.to_utc())
            .filter(|d| *d > now)
            .or_else(|| {
                WAIT.captures(reason)
                    .and_then(|m| m[1].parse::<i64>().ok())
                    .and_then(chrono::Duration::try_seconds)
                    .and_then(|d| now.checked_add_signed(d))
            });
        if let Some(t) = reset {
            error["resets_at"] = json!(t.to_rfc3339());
        }
    }
    error
}

impl Adapter {
    pub(super) fn acp_begin(&mut self) {
        self.emit("status", json!({"state":"active"}));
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
        let mut params = json!({"cwd":self.setting("cwd","."),"mcpServers":[]});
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
            self.thread = None;
            self.confirmed = false;
            "session/new"
        };
        if self.thread.is_some() {
            params["sessionId"] = json!(self.thread);
        }
        self.request(method, params);
    }

    fn acp_configure(&mut self, response: &Value) {
        if response["configOptions"].is_array() {
            self.turn.acp.options = response["configOptions"].clone();
        }
        let mut effort = self.effort().to_ascii_lowercase();
        if effort.is_empty() {
            effort = "high".into();
        }
        let model = self.setting("model", "gemini-4-neon").to_owned();
        let menu = self.turn.acp.options.clone();
        let options = list(&menu);
        for option in [
            options.iter().find(|o| o["id"] == "model"),
            options.iter().find(|o| o["category"] == "thought_level"),
        ]
        .into_iter()
        .flatten()
        {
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
        self.connected = true;
        let prompt = if self.thread.is_some() && !self.confirmed {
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
        if let Some(error) = frame.get("error").filter(|e| !e.is_null()) {
            let reason = error["message"]
                .as_str()
                .unwrap_or("Antigravity request failed");
            let details = refused(reason);
            if matches!(method, "session/load" | "session/resume")
                && self.settings["require_existing_session"] != true
                && details["class"] == "provider_error"
            {
                self.thread = None;
                self.confirmed = false;
                self.acp_open();
            } else if self.turn.interrupt.is_some() {
                self.finish(json!({"status":"interrupted"}));
            } else {
                self.fail(details);
            }
            return;
        }
        match method {
            "initialize" => {
                self.turn.acp.capabilities = r["agentCapabilities"].clone();
                self.request(
                    "authenticate",
                    json!({"methodId":self.setting("auth_method","oauth-personal")}),
                );
            }
            "authenticate" => self.acp_open(),
            "session/new" | "session/load" | "session/resume" => {
                if let Some(sid) = r["sessionId"].as_str().filter(|v| !v.is_empty()) {
                    self.thread = Some(sid.to_owned());
                }
                if self.thread.is_none() {
                    self.fail(failure("Antigravity returned no session id"));
                    return;
                }
                self.acp_configure(r);
            }
            "session/set_config_option" => self.acp_configure(r),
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
                    .find(|v| v["kind"] == "allow_once" && !string(&v["optionId"]).is_empty());
                if current && question {
                    let title = string(&call["title"]).trim();
                    let names = options
                        .iter()
                        .filter_map(|v| v["name"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let choices = if names.is_empty() {
                        String::new()
                    } else {
                        format!(" (choices: {names})")
                    };
                    let question: String = format!("{title}{choices}").chars().take(500).collect();
                    let note = format!(
                        "Antigravity asked a question during the run that no one could answer, so it was cancelled: {}. Ask it on the task to get an answer.",
                        question.trim_end_matches('.')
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
                if let Some(choice) = allow.filter(|_| current && !question) {
                    json!({"outcome":{"outcome":"selected","optionId":choice["optionId"]}})
                } else {
                    json!({"outcome":{"outcome":"cancelled"}})
                }
            }
            "elicitation/create" | "session/elicitation" | "session/elicitation/create" => {
                json!({"action":"cancel"})
            }
            _ => {
                self.write(json!({"jsonrpc":"2.0","id":request,"error":{"code":-32601,"message":"unsupported client request"}}));
                return;
            }
        };
        self.write(json!({"jsonrpc":"2.0","id":request,"result":result}));
    }

    fn acp_update(&mut self, update: &Value) {
        let text = string(&update["content"]["text"]);
        match string(&update["sessionUpdate"]) {
            "agent_message_chunk" if !text.is_empty() => {
                let lower = text.to_lowercase();
                if lower.trim_start().starts_with('⚠')
                    && (lower.contains("quota")
                        || lower.contains("limit reached")
                        || lower.contains("exhausted"))
                {
                    self.turn.acp.notice = Some(text.to_owned());
                    return;
                }
                let chunk = if let Some(notice) = self.turn.acp.notice.take() {
                    format!("{notice}{text}")
                } else {
                    text.to_owned()
                };
                let s = &mut self.turn.acp;
                if let Some(mid) = update["messageId"].as_str().filter(|m| !m.is_empty()) {
                    if s.message.as_deref().is_some_and(|m| m != mid) {
                        s.paragraph = true;
                        self.turn.reply.clear();
                    }
                    s.message = Some(mid.to_owned());
                }
                let piece = if s.streamed && s.paragraph {
                    format!("\n\n{}", chunk.trim_start())
                } else {
                    chunk
                };
                s.paragraph = false;
                s.streamed = true;
                self.turn.reply.push_str(&piece);
                self.emit("delta", json!({"delta_kind":"text","text":piece}));
            }
            "agent_thought_chunk" if !text.is_empty() => {
                self.emit("delta", json!({"delta_kind":"thought","text":text}))
            }
            "tool_call" | "tool_call_update" => {
                let key = string(&update["toolCallId"]);
                if key.is_empty() || self.turn.seen.insert(key.to_owned()) {
                    self.turn.reply.clear();
                    self.turn.acp.paragraph = true;
                    self.emit("tool",json!({"tool":update["kind"],"item_id":update["toolCallId"],"status":"started"}));
                }
            }
            "plan" => {}
            _ => return,
        }
        self.confirmed = true;
    }

    fn acp_result(&mut self, result: &Value) {
        if self.turn.interrupt.is_some() {
            self.finish(json!({"status":"interrupted"}));
            return;
        }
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
        if let Some(note) = self
            .turn
            .acp
            .notice
            .take()
            .or_else(|| (stop == "refusal").then(|| "Antigravity usage limit reached".into()))
        {
            let mut fields = refused("Antigravity usage limit reached");
            fields["error"] = json!(note);
            self.fail(fields);
        } else if matches!(stop, "error" | "max_tokens" | "max_turn_requests") {
            self.fail(failure(&format!("Antigravity stopped: {stop}")));
        } else {
            self.confirmed = true;
            self.turn.reply = std::iter::once(self.turn.reply.trim())
                .chain(self.turn.acp.questions.iter().map(String::as_str))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            self.answer();
            self.finish(
                json!({"status":if stop == "cancelled" {"interrupted"} else {"completed"}}),
            );
        }
    }
}
