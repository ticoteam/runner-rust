use super::*;

mod settings;
pub(crate) use settings::pi_gateway;

// One adapter owns one Pi thread. A maintenance turn can finish before
// anyone reads its report, so keep these observations outside the turn.
#[derive(Default)]
pub(super) struct Report {
    compacted: bool,
    context: Option<u64>,
}

impl Report {
    pub(super) fn record(&mut self, turn: &Turn) {
        self.compacted |= turn.compacted;
        if let Some(size) = turn.context.filter(|n| *n > 0) {
            self.context = Some(size);
        }
    }
}

fn has_result(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(ok) => *ok,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

#[derive(Default)]
pub(super) struct Stream {
    prompt: String,
    prompt_accepted: bool,
    steering: Option<Steer>,
    queued: Vec<String>,
    clearing: Option<String>,
    acknowledged: bool,
    cut_off: bool,
    gateway: bool,
    manual: bool,
}

// The driver serializes person inputs. An automatic context restore is a
// separate RPC and must never serve as proof of delivery for one of these.
struct Steer {
    request: String,
    message: String,
    text: String,
    phase: Phase,
}

enum Phase {
    Running,
    Settled { aborted: bool },
    Clearing { aborted: bool },
}

fn queue_text(item: &Value) -> String {
    match item {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => item.to_string(),
    }
}

fn model(name: &str) -> String {
    let name = if name == "default" {
        "deepseek-v4.1-flash"
    } else {
        name
    };
    let vendor = match name {
        "deepseek-v4.1-flash" | "deepseek-v4-pro" => "deepseek",
        "kimi-k3" | "kimi-k2.7-code" => "moonshotai",
        "llama-4-maverick" => "meta-llama",
        "devstral-2512" => "mistralai",
        "mistral-medium-3.5" => return "mistralai/mistral-medium-3-5".to_owned(),
        "minimax-m3.1-flash" => "minimax",
        other => return other.to_owned(),
    };
    format!("{vendor}/{name}")
}

// Pi forwards whatever number its provider sent. A whole float or a padded
// string is still a count, and dropping it would leave a request unpriced.
fn usage_fields(usage: &Value, increment: bool) -> Value {
    let n = |names: &[&str]| {
        names
            .iter()
            .find_map(|key| u64::try_from(compact_window(&usage[*key])?).ok())
            .unwrap_or_default()
    };
    let input = n(&[
        "input",
        "input_tokens",
        "inputTokens",
        "prompt_tokens",
        "promptTokens",
    ]);
    let output = n(&[
        "output",
        "output_tokens",
        "outputTokens",
        "completion_tokens",
        "completionTokens",
    ]);
    let total = n(&["total", "total_tokens", "totalTokens"]);
    let total = if total == 0 {
        input.saturating_add(output)
    } else {
        total
    };
    let mut fields = json!({"input":input,"output":output,"total":total});
    if increment {
        let cached = n(&["cacheRead", "cache_read", "cachedTokens"]);
        let writes = n(&["cacheWrite", "cache_write"]);
        let plain = input.saturating_add(writes);
        fields["usage"] = json!({"input":plain.saturating_add(cached),"cached":cached,
            "cache_write":writes,"output":output,"requests":[[plain,cached,output]]});
    }
    fields
}

// A Pi message can include previous reasoning, tools and text. Only its
// latest answer after the last tool belongs in the final response.
fn answer_text(message: &Value) -> &str {
    if !message["role"].is_null() && message["role"] != "assistant" {
        return "";
    }
    let content = message.get("content").unwrap_or(message);
    if let Some(s) = content.as_str() {
        return s;
    }
    for block in list(content).iter().rev() {
        if block["type"] == "toolCall" {
            break;
        }
        if let Some(text) = block.as_str().filter(|s| !s.trim().is_empty()) {
            return text;
        }
        if (block["type"].is_null() || block["type"] == "text")
            && let Some(text) = block["text"].as_str().filter(|s| !s.is_empty())
        {
            return text;
        }
    }
    ""
}

fn model_error(reason: &str, gateway: bool) -> Value {
    if !gateway {
        return json!({"error":reason,"limit":is_limit(reason)});
    }
    let (status, body) = reason.split_once(':').unwrap_or(("", reason));
    let parsed = serde_json::from_str::<Value>(body).unwrap_or_default();
    let detail = parsed
        .get("error")
        .filter(|v| v.is_object())
        .unwrap_or(&parsed);
    let lower = reason.to_ascii_lowercase();
    let code = detail["code"].as_str();
    let label = code.or_else(|| {
        [
            ("cap_reached", "monthly cap is reached"),
            ("cap_reached", "gateway cap reached"),
            ("out_of_credit", "this company is out of credit"),
            ("rate_limited", "too many refused keys"),
            ("revoked_key", "gateway key was revoked"),
            ("unknown_key", "unknown gateway key"),
            ("no_route", "no route for this model"),
            ("upstream_unavailable", "the model is unavailable"),
        ]
        .into_iter()
        .find_map(|(name, words)| (lower.contains(name) || lower.contains(words)).then_some(name))
    });
    let description = match label {
        Some("cap_reached") => "Gateway cap reached: this gateway key has used its monthly spend limit (cap_reached)".to_owned(),
        Some("out_of_credit") => "Tico models are paused: this company is out of credit. Your bots use their other models until credit is added (out_of_credit)".to_owned(),
        Some("rate_limited") => "Tico AI Gateway: rate limited; retrying after the Gateway's requested wait (rate_limited)".to_owned(),
        Some(name @ ("revoked_key" | "unknown_key")) => format!("Tico AI Gateway: key not recognised (api key invalid: {name})"),
        Some("upstream_unavailable") => "Tico AI Gateway is unavailable, try again (upstream_unavailable)".to_owned(),
        Some("no_route") => "Tico AI Gateway: no Tico route for this request (no_route)".to_owned(),
        _ => detail["message"].as_str().map(|text| text.trim().chars().take(200).collect()).unwrap_or_else(|| reason.to_owned()),
    };
    let mut error = json!({"error":description,"limit":is_limit(&description)});
    // A status alone doesn't establish that the gateway refused a key or
    // exhausted its allowance. Only classify matching structured replies.
    match (status.trim(), code) {
        ("429", Some("cap_reached" | "rate_limited" | "out_of_credit")) => {
            error["code"] = json!("api_error_429");
            error["class"] = json!("usage_limit");
        }
        ("401", Some("unknown_key" | "revoked_key")) => {
            error["code"] = json!("api_error_401");
            error["class"] = json!("permission_error");
        }
        _ => {}
    }
    error
}

impl Adapter {
    /// Consume the compaction notice for this thread's finished turns.
    pub fn take_pi_compaction(&mut self) -> bool {
        std::mem::take(&mut self.pi_report.compacted)
    }

    /// Consume the latest positive context estimate independently.
    pub fn take_pi_context(&mut self) -> Option<u64> {
        self.pi_report.context.take()
    }

    fn pi_level(&self) -> &'static str {
        match self.effort().to_ascii_lowercase().as_str() {
            "xhigh" | "max" => "max",
            "high" => "high",
            _ => "low",
        }
    }

    /// Refresh the next turn's settings on a retained process. Defer writes
    /// until begin so the driver can gate them with the prompt or compaction.
    pub fn refresh_pi_effort(&mut self, settings: &Value) {
        if self.runtime == Runtime::Pi && !self.active() {
            for key in ["reasoning_effort", "effort"] {
                self.settings[key] = settings[key].clone();
            }
        }
    }

    pub(super) fn pi_args(&self) -> Vec<String> {
        let name = model(self.setting("model", "default"));
        let provider = if name.starts_with("tico-") {
            "tico"
        } else {
            "openrouter"
        };
        let mut args = [
            "--mode",
            "rpc",
            "--provider",
            provider,
            "--model",
            &name,
            "--thinking",
            self.pi_level(),
            "--tools",
            "read,bash,edit,write,grep,find,ls,tool_search",
            "--session-id",
            self.thread_id().unwrap_or_default(),
            "--session-dir",
            self.setting("session_dir", "."),
            "--approve",
        ]
        .map(str::to_owned)
        .to_vec();
        let mut skill_dirs: Vec<String> = list(&self.settings["skill_roots"])
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if let Some(dir) = self.settings["company_skills"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let root = std::path::Path::new(dir)
                .join(".claude/skills")
                .display()
                .to_string();
            if !skill_dirs.contains(&root) {
                skill_dirs.push(root);
            }
        }
        for dir in skill_dirs {
            args.extend(["--skill".into(), dir]);
        }
        args
    }

    pub(super) fn pi_begin(&mut self, text: &str) {
        self.emit("status", json!({"state":"active"}));
        let level = self.pi_level();
        if self.connected && self.pi_thinking != Some(level) {
            // Pi accepts this command without an id. Even a refusal is an
            // unrelated response and cannot confirm or fail the prompt.
            self.write(json!({"type":"set_thinking_level","level":level}));
        }
        self.pi_thinking = Some(level);
        self.connected = true;
        self.turn.pi.manual = text == "/compact";
        self.pi_send(text);
    }

    fn pi_send(&mut self, text: &str) {
        self.turn.pi.prompt = id();
        if self.turn.pi.manual {
            self.write(json!({"type":"compact","id":self.turn.pi.prompt}));
        } else {
            self.write(json!({"type":"prompt","id":self.turn.pi.prompt,"message":text}));
        }
    }

    pub(super) fn pi_steer(&mut self, text: &str) {
        if !self.turn.pi.manual {
            self.write(json!({"type":"steer","message":text,"id":id()}));
        }
    }

    pub(super) fn pi_steer_message(&mut self, message: &str, text: &str) {
        if self.turn.pi.manual || self.pi_steer_pending() {
            return;
        }
        let request = id();
        self.write(json!({"type":"steer","message":text,"id":request}));
        self.turn.pi.steering = Some(Steer {
            request,
            message: message.to_owned(),
            text: text.to_owned(),
            phase: Phase::Running,
        });
    }

    pub(super) fn pi_steer_pending(&self) -> bool {
        self.turn.pi.steering.is_some()
    }

    pub(super) fn pi_prompt_accepted(&self) -> bool {
        self.turn.pi.prompt_accepted
    }

    fn pi_steer_response(&mut self, msg: &Value) -> bool {
        let Some(mut steer) = self
            .turn
            .pi
            .steering
            .take_if(|s| msg["id"] == s.request.as_str())
        else {
            return false;
        };
        match steer.phase {
            Phase::Clearing { aborted } => {
                // After settlement the queue is the only witness. If Pi
                // hands the exact text back, leave its hub id for carry.
                let taken = msg["data"]["steering"]
                    .as_array()
                    .is_some_and(|items| !items.iter().any(|item| queue_text(item) == steer.text));
                if taken {
                    self.turn.recorded_inputs.insert(steer.message);
                } else {
                    self.emit("steer_refused", json!({"error":"the pi turn has ended"}));
                }
                self.pi_settle(aborted);
            }
            _ if msg["success"] != true => {
                // Stop still needs its clear and abort if the model is live.
                if self.turn.interrupt.is_none() || matches!(steer.phase, Phase::Settled { .. }) {
                    let detail = queue_text(&msg["error"]);
                    let error = format!("pi refused the message: {detail}");
                    self.turn.error = Some(model_error(&error, false));
                    self.pi_settle(false);
                }
            }
            Phase::Running => {
                self.turn.recorded_inputs.insert(steer.message);
            }
            Phase::Settled { aborted } => {
                steer.request = id();
                steer.phase = Phase::Clearing { aborted };
                self.write(json!({"type":"clear_queue","id":steer.request}));
                self.turn.pi.steering = Some(steer);
            }
        }
        true
    }

    pub(crate) fn pi_extension_reply(frame: &Value) -> Option<Value> {
        (frame["type"] == "extension_ui_request"
            && matches!(
                string(&frame["method"]),
                "input" | "editor" | "select" | "confirm"
            ))
        .then(|| json!({"type":"extension_ui_response","id":frame["id"],"cancelled":true}))
    }

    pub(super) fn pi_interrupt(&mut self) {
        if self.pi_waiting_after_settlement() {
            return;
        }
        self.turn.pi.clearing = Some(id());
        self.write(json!({"type":"clear_queue","id":self.turn.pi.clearing}));
    }

    fn pi_confirm(&mut self) {
        if !self.turn.pi.acknowledged {
            self.confirmed = true;
            self.turn.pi.acknowledged = true;
            self.emit("thread_confirmed", json!({}));
        }
    }

    fn pi_waiting_after_settlement(&self) -> bool {
        self.turn
            .pi
            .steering
            .as_ref()
            .is_some_and(|s| !matches!(s.phase, Phase::Running))
    }

    pub(super) fn pi_receive(&mut self, msg: &Value) {
        let kind = string(&msg["type"]);
        if kind == "extension_ui_request" {
            if let Some(reply) = Self::pi_extension_reply(msg) {
                self.write(reply);
            }
            return;
        }
        if kind == "response" && self.pi_steer_response(msg) {
            return;
        }
        if self.pi_waiting_after_settlement() {
            return;
        }
        let body = &msg["message"];
        match kind {
            "response"
                if self
                    .turn
                    .pi
                    .clearing
                    .as_ref()
                    .is_some_and(|id| msg["id"] == id.as_str()) =>
            {
                // Only the same live turn can receive this response. Once
                // settled, a late clear must never abort a subsequent turn.
                self.turn.pi.clearing = None;
                self.write(json!({"type":"abort"}));
                let messages: Vec<_> = ["steering", "followUp"]
                    .into_iter()
                    .flat_map(|key| list(&msg["data"][key]))
                    .map(queue_text)
                    .collect();
                if !messages.is_empty() {
                    self.emit("queue_cleared", json!({"messages":messages}));
                }
            }
            "response" if !self.turn.pi.prompt.is_empty() && msg["id"] == self.turn.pi.prompt => {
                self.turn.pi.prompt.clear();
                if msg["success"] != true {
                    let reason = msg["error"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("pi refused the {}", string(&msg["command"])));
                    self.turn.error = Some(model_error(&reason, false));
                    self.pi_settle(false);
                } else if !self.turn.pi.manual {
                    self.turn.pi.prompt_accepted = true;
                    if msg["data"]["disposition"] == "handled" {
                        self.pi_settle(false);
                    } else {
                        self.pi_confirm();
                    }
                }
            }
            "response"
                if msg["success"] != true
                    && self
                        .turn
                        .restore_key
                        .take_if(|key| msg["id"] == key.as_str())
                        .is_some() =>
            {
                self.emit("steer_refused", json!({"error":msg["error"]}));
            }
            "queue_update" => {
                self.turn.pi.queued = ["steering", "followUp"]
                    .into_iter()
                    .flat_map(|key| list(&msg[key]))
                    .map(queue_text)
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "message_update" => {
                let delta = &msg["assistantMessageEvent"];
                if delta["type"] == "text_delta" && !string(&delta["delta"]).is_empty() {
                    self.emit("delta", json!({"text":delta["delta"],"delta_kind":"text"}));
                }
                if msg["usage"].is_object() {
                    let fields = usage_fields(&msg["usage"], false);
                    if fields["total"] != 0 {
                        self.emit("tokens", fields);
                    }
                }
            }
            "message_end" | "turn_end" => {
                let mut text = answer_text(body).to_owned();
                if kind == "turn_end" {
                    if !text.is_empty() && !self.turn.pi.cut_off {
                        self.turn.reply = text;
                    }
                    return;
                }
                let failed = body["role"] == "assistant"
                    && body["stopReason"] == "error"
                    && !string(&body["errorMessage"]).is_empty();
                let gateway = body["provider"] == "tico";
                self.turn.pi.gateway |= gateway;
                let partial = failed && gateway && !text.trim().is_empty();
                if failed {
                    let error = model_error(string(&body["errorMessage"]), gateway);
                    if partial {
                        text = format!(
                            "{}\n\n(The Tico AI Gateway cut this reply off: {})",
                            text.trim_end(),
                            string(&error["error"])
                        );
                        self.turn.pi.cut_off = true;
                    } else {
                        self.turn.error = Some(error);
                    }
                }
                if body["role"] == "assistant" && body["usage"].is_object() && !partial {
                    let fields = usage_fields(&body["usage"], true);
                    if !failed || !gateway || fields["total"] != 0 {
                        // Pi's reported total may omit cached input. The last
                        // priced request determines the current context size.
                        let usage = &fields["usage"];
                        self.turn.context =
                            Some(count(&usage["input"]).saturating_add(count(&usage["output"])));
                        self.emit("tokens", fields);
                    }
                }
                if !text.is_empty() {
                    self.turn.reply = text;
                    self.emit("message", json!({"text":self.turn.reply,"final":false}));
                }
            }
            "tool_execution_start" | "tool_execution_end" => {
                if kind == "tool_execution_start" {
                    self.turn.reply.clear();
                }
                let name = string(&msg["toolName"]);
                self.emit("tool", json!({"tool":name,"name":name,"phase":kind}));
            }
            "error" => {
                let reason = msg["error"]["message"]
                    .as_str()
                    .or_else(|| msg["error"].as_str())
                    .or_else(|| body.as_str())
                    .unwrap_or("pi error");
                let mut error = model_error(reason, self.turn.pi.gateway);
                if let Some(previous) = &self.turn.error {
                    for field in ["class", "code"] {
                        if !previous[field].is_null() {
                            error[field] = previous[field].clone();
                        }
                    }
                }
                self.turn.error = Some(error);
            }
            "compaction_end" if self.turn.pi.manual && msg["reason"] == "manual" => {
                let err = string(&msg["errorMessage"]);
                if msg["result"].is_object() || err.contains("Already compacted") {
                    self.turn.context = compact_window(&msg["result"]["estimatedTokensAfter"])
                        .map(|size| size as u64);
                    self.turn.compacted = true;
                    self.pi_confirm();
                    if msg["result"]["usage"].is_object() {
                        self.emit("tokens", usage_fields(&msg["result"]["usage"], true));
                    }
                    self.pi_settle(false);
                } else {
                    if msg["aborted"] != true {
                        let text = if err.is_empty() {
                            "pi could not compact the session"
                        } else {
                            err
                        };
                        self.turn.error = Some(model_error(text, false));
                    }
                    self.pi_settle(msg["aborted"] == true);
                }
            }
            "compaction_end" if has_result(&msg["result"]) => self.compacted(),
            "agent_settled" if !self.turn.pi.manual => {
                let queued = std::mem::take(&mut self.turn.pi.queued);
                if self.turn.interrupt.is_none() && msg["aborted"] != true && !queued.is_empty() {
                    self.write(json!({"type":"clear_queue"}));
                    self.pi_send(&queued.join("\n\n"));
                } else {
                    self.pi_settle(msg["aborted"] == true);
                }
            }
            _ => {}
        }
    }

    /// Pi can report why a model call failed and then exit without settling.
    /// That report is the cause. A stop still ends as an interruption, and
    /// an exit with no report is left to the shared process diagnostics.
    pub(super) fn pi_exit(&mut self, code: i32) {
        if self.turn.interrupt.is_none()
            && let Some(cause) = self.turn.error.take()
        {
            self.fail(json!({"error":cause["error"],"limit":cause["limit"],
                "exit_code":code,"process_exit":true}));
        }
    }

    fn pi_settle(&mut self, aborted: bool) {
        // Retain exclusive use of this process until a late reply is
        // resolved. No subsequent turn may have its queue cleared here.
        if self.turn.interrupt.is_none()
            && let Some(steer) = self.turn.pi.steering.as_mut()
        {
            steer.phase = Phase::Settled { aborted };
            return;
        }
        self.turn.pi.steering = None;
        if self.turn.interrupt.is_some() {
            self.finish(json!({"status":"interrupted"}));
        } else if let Some(fields) = self.turn.error.take() {
            self.fail(fields);
        } else if aborted {
            self.fail(model_error("pi stopped the turn before it ended", false));
        } else {
            self.answer();
            self.finish(json!({"status":"completed"}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_persons_steer_acknowledges_their_input() {
        let mut pi = Adapter::new("pi", json!({})).unwrap();
        pi.begin("test");
        pi.refresh_after_compaction("keep this".into());
        pi.steer_message("person", "hello");
        let key = pi.turn.pi.steering.as_ref().unwrap().request.clone();
        pi.receive(json!({"type":"compaction_end","result":{"estimatedTokensAfter":5}}));
        let restore = pi.turn.restore_key.clone().unwrap();
        assert_ne!(restore, key);
        let ack = |id: &str| json!({"type":"response","command":"steer","success":true,"id":id});
        pi.receive(ack(&restore));
        assert!(pi.restored());
        assert!(pi.steer_pending());
        assert!(!pi.input_recorded("person"));
        pi.receive(ack(&key));
        assert!(!pi.steer_pending());
        assert!(pi.input_recorded("person"));
        assert!(!pi.prompt_accepted());
    }

    #[test]
    fn a_handled_prompt_is_accepted_without_confirming_a_session() {
        let mut pi = Adapter::new("pi", json!({})).unwrap();
        pi.begin("handled");
        let request = pi.turn.pi.prompt.clone();
        pi.receive(json!({"type":"response","id":request,"success":true,
            "data":{"disposition":"handled"}}));
        assert!(!pi.active());
        assert!(!pi.confirmed());
        assert!(pi.prompt_accepted());
        pi.begin("new");
        assert!(!pi.prompt_accepted());
    }

    #[test]
    fn a_late_steer_is_recorded_only_if_absent_from_the_returned_queue() {
        for (data, delivered) in [
            (json!({"steering":[]}), true),
            (json!({"steering":["first"],"followUp":["late"]}), true),
            (json!({"steering":["first","late"]}), false),
            (json!({"steering":"late"}), false),
            (Value::Null, false),
        ] {
            let mut pi = Adapter::new("pi", json!({})).unwrap();
            pi.begin("test");
            pi.steer_message("second", "late");
            let request = pi.turn.pi.steering.as_ref().unwrap().request.clone();
            pi.receive(json!({"type":"agent_settled"}));
            pi.receive(json!({"type":"response","id":request,"success":true}));
            let clear = pi.turn.pi.steering.as_ref().unwrap().request.clone();
            assert!(!pi.input_recorded("second"));
            pi.receive(json!({"type":"response","id":clear,"success":true,"data":data}));
            assert_eq!(pi.input_recorded("second"), delivered);
            assert!(!pi.active());
        }
    }

    fn writes(effects: Vec<Effect>) -> Vec<Value> {
        effects
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Write(frame) => Some(frame),
                _ => None,
            })
            .collect()
    }

    fn success(id: &Value, data: Value) -> Value {
        json!({"type":"response","id":id,"success":true,"data":data})
    }

    #[test]
    fn a_steer_answered_late_is_delivered_once_and_never_clears_the_next_turn() {
        let mut pi = Adapter::new("pi", json!({})).unwrap();
        pi.begin("first");
        let turn = pi.turn_id().unwrap().to_owned();
        let steer = writes(pi.steer_message("person", "late")).remove(0);
        assert!(pi.receive(json!({"type":"agent_settled"})).is_empty());
        // A new turn has to wait for the answer, so it cannot own the clear.
        assert!(writes(pi.begin("second")).is_empty());
        assert_eq!(pi.turn_id(), Some(turn.as_str()));

        let steered = success(&steer["id"], Value::Null);
        let clear = writes(pi.receive(steered.clone()));
        assert_eq!(clear.len(), 1);
        assert_eq!(clear[0]["type"], "clear_queue");
        assert!(!pi.input_recorded("person"));
        let cleared = success(&clear[0]["id"], json!({"steering":[],"followUp":[]}));
        assert!(writes(pi.receive(cleared.clone())).is_empty());
        assert!(pi.input_recorded("person"));
        assert!(!pi.active());

        let next = writes(pi.begin("second"));
        assert_eq!(next.len(), 1);
        assert_eq!(next[0]["type"], "prompt");
        for reply in [steered, cleared] {
            assert!(pi.receive(reply).is_empty());
        }
        assert!(pi.active());
        assert!(!pi.input_recorded("person"));
        assert!(writes(pi.receive(success(&next[0]["id"], Value::Null))).is_empty());
        assert!(writes(pi.receive(json!({"type":"agent_settled"}))).is_empty());
        assert!(!pi.active());
    }

    #[test]
    fn a_steer_left_unanswered_by_a_stop_cannot_touch_the_next_turn() {
        let mut pi = Adapter::new("pi", json!({})).unwrap();
        pi.begin("first");
        let steer = writes(pi.steer_message("person", "late")).remove(0);
        let clear = writes(pi.interrupt()).remove(0);
        pi.receive(json!({"type":"agent_settled","aborted":true}));
        assert!(!pi.active());
        // Nobody confirmed the input, so the driver still has to return it.
        assert!(!pi.input_recorded("person"));

        pi.begin("second");
        for id in [&steer["id"], &clear["id"]] {
            assert!(pi.receive(success(id, json!({"steering":[]}))).is_empty());
        }
        assert!(pi.active());
        assert!(!pi.input_recorded("person"));
    }

    #[test]
    fn a_steer_that_may_not_be_sent_leaves_no_request_behind() {
        for state in ["idle", "settled", "compacting", "stopping"] {
            let mut pi = Adapter::new("pi", json!({})).unwrap();
            match state {
                "idle" => (),
                "compacting" => drop(pi.begin("/compact")),
                _ => drop(pi.begin("first")),
            }
            if state == "settled" {
                pi.receive(json!({"type":"agent_settled"}));
            } else if state == "stopping" {
                pi.interrupt();
            }
            assert!(pi.steer_message("person", "refused").is_empty(), "{state}");
            assert!(pi.turn.pi.steering.is_none(), "{state}");
            assert!(!pi.input_recorded("person"), "{state}");
        }

        // A second ask must not replace the one Pi still has to answer.
        let mut pi = Adapter::new("pi", json!({})).unwrap();
        pi.begin("first");
        let steer = writes(pi.steer_message("one", "sent")).remove(0);
        assert!(pi.steer_message("two", "refused").is_empty());
        assert!(pi.receive(success(&steer["id"], Value::Null)).is_empty());
        assert!(pi.input_recorded("one"));
        assert!(!pi.input_recorded("two"));
        assert!(!pi.steer_pending());
    }

    #[test]
    fn context_uses_last_request_with_cache_and_survives_unpriced_messages() {
        let mut adapter = Adapter::new("pi", json!({})).unwrap();
        adapter.begin("test");
        for (usage, size) in [
            (json!({"input":25,"output":2}), 27),
            (
                json!({"input":1,"cacheWrite":4,"cacheRead":10,"output":3,"totalTokens":4}),
                18,
            ),
        ] {
            adapter.receive(json!({"type":"message_end","message":{
                "role":"assistant","usage":usage
            }}));
            assert_eq!(adapter.prompt_context(), (size, false));
        }
        adapter.receive(json!({"type":"message_end","message":{"role":"assistant"}}));
        adapter.receive(json!({"type":"agent_settled"}));
        assert_eq!(adapter.prompt_context(), (18, false));
    }

    #[test]
    fn manual_compaction_keeps_the_new_estimate_without_steering() {
        for (response, context) in [
            (json!({"result":{"estimatedTokensAfter":42}}), (42, true)),
            (json!({"errorMessage":"Already compacted"}), (0, true)),
            (json!({"aborted":true}), (0, false)),
        ] {
            let mut adapter = Adapter::new("pi", json!({})).unwrap();
            adapter.begin("/compact");
            adapter.refresh_after_compaction("standing instructions".into());
            let mut event = response;
            event["type"] = json!("compaction_end");
            event["reason"] = json!("manual");
            let effects = adapter.receive(event);
            assert!(effects.iter().all(|e| matches!(e, Effect::Event(_))));
            assert_eq!(adapter.prompt_context(), context);
            assert!(!adapter.active());
        }
    }
}
