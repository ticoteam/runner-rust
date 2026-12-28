use super::*;

#[derive(Default)]
pub(super) struct Stream {
    prompt: String,
    steering: HashSet<String>,
    queued: Vec<String>,
    acknowledged: bool,
    cut_off: bool,
    manual: bool,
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

fn usage_fields(usage: &Value, increment: bool) -> Value {
    let n = |names: &[&str]| {
        names
            .iter()
            .map(|key| count(&usage[*key]))
            .find(|n| *n > 0)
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

fn model_error(reason: &str, gateway: bool) -> Value {
    let mut error = json!({"error":reason,"limit":is_limit(reason)});
    if gateway
        && let Some((status, body)) = reason.split_once(':')
        && let Ok(doc) = serde_json::from_str::<Value>(body.trim())
    {
        let detail = doc.get("error").unwrap_or(&doc);
        if let Some(text) = detail["message"].as_str() {
            error["error"] = json!(text.chars().take(200).collect::<String>());
        }
        match status.trim() {
            "429" => {
                error["code"] = json!("api_error_429");
                error["limit"] = json!(true);
                error["class"] = json!("usage_limit");
            }
            n @ ("401" | "403") => {
                error["code"] = json!(format!("api_error_{n}"));
                error["class"] = json!("permission_error");
            }
            _ => {}
        }
    }
    error
}

impl Adapter {
    pub(super) fn pi_args(&self) -> Vec<String> {
        let name = model(self.setting("model", "default"));
        let provider = if name.starts_with("tico-") {
            "tico"
        } else {
            "openrouter"
        };
        let effort = match self.effort().to_ascii_lowercase().as_str() {
            "xhigh" | "max" => "max",
            "high" => "high",
            _ => "low",
        };
        let mut args = [
            "--mode",
            "rpc",
            "--provider",
            provider,
            "--model",
            &name,
            "--thinking",
            effort,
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
        for dir in list(&self.settings["skill_roots"])
            .iter()
            .filter_map(Value::as_str)
        {
            args.extend(["--skill".into(), dir.to_owned()]);
        }
        args
    }

    pub(super) fn pi_begin(&mut self, text: &str) {
        self.connected = true;
        self.emit("status", json!({"state":"active"}));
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
            let key = id();
            self.turn.pi.steering.insert(key.clone());
            self.write(json!({"type":"steer","message":text,"id":key}));
        }
    }

    pub(super) fn pi_interrupt(&mut self) {
        self.write(json!({"type":"clear_queue","id":id()}));
        self.write(json!({"type":"abort"}));
    }

    fn pi_confirm(&mut self) {
        if !self.turn.pi.acknowledged {
            self.confirmed = true;
            self.turn.pi.acknowledged = true;
            self.emit("thread_confirmed", json!({}));
        }
    }

    pub(super) fn pi_receive(&mut self, msg: &Value) {
        let kind = string(&msg["type"]);
        let body = &msg["message"];
        match kind {
            "response" if msg["id"] == self.turn.pi.prompt => {
                if msg["success"] != true {
                    self.fail(model_error(string(&msg["error"]), false));
                } else if msg["data"]["disposition"] == "handled" {
                    self.finish(json!({"status":"completed"}));
                } else if !self.turn.pi.manual {
                    self.pi_confirm();
                }
            }
            "response"
                if self.turn.pi.steering.remove(string(&msg["id"])) && msg["success"] != true =>
            {
                self.emit("steer_refused", json!({"error":msg["error"]}));
            }
            "session" if msg["id"].is_string() => self.pi_confirm(),
            "extension_ui_request"
                if matches!(
                    string(&msg["method"]),
                    "input" | "editor" | "select" | "confirm"
                ) =>
            {
                self.write(json!({"type":"extension_ui_response","id":msg["id"],"cancelled":true}));
            }
            "queue_update" => {
                self.turn.pi.queued = ["steering", "followUp"]
                    .into_iter()
                    .flat_map(|key| list(&msg[key]))
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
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
            "message_end" | "turn_end" if body["role"] == "assistant" => {
                let mut text = list(&body["content"])
                    .iter()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if let Some(s) = body["content"].as_str() {
                    text = s.to_owned();
                }
                if kind == "turn_end" {
                    if !text.is_empty() && !self.turn.pi.cut_off {
                        self.turn.reply = text;
                    }
                    return;
                }
                let failed = body["stopReason"] == "error" && body["errorMessage"].is_string();
                let gateway = body["provider"] == "tico";
                if failed {
                    let error = model_error(string(&body["errorMessage"]), gateway);
                    if gateway && !text.trim().is_empty() {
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
                if body["usage"].is_object() && !self.turn.pi.cut_off {
                    let fields = usage_fields(&body["usage"], true);
                    if !failed || !gateway || fields["total"] != 0 {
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
                self.emit(
                    "tool",
                    json!({"tool":msg["toolName"],"name":msg["toolName"],"phase":kind}),
                );
            }
            "error" => {
                let reason = msg["error"]["message"]
                    .as_str()
                    .or_else(|| msg["error"].as_str())
                    .or_else(|| body.as_str())
                    .unwrap_or("pi error");
                self.turn.error = Some(model_error(reason, false));
            }
            "compaction_end" if self.turn.pi.manual => {
                let err = string(&msg["errorMessage"]);
                if msg["result"].is_object() || err.contains("Already compacted") {
                    if msg["result"]["usage"].is_object() {
                        self.emit("tokens", usage_fields(&msg["result"]["usage"], true));
                    }
                    self.finish(json!({"status":"completed"}));
                } else {
                    self.fail(model_error(err, false));
                }
            }
            "agent_settled" if !self.turn.pi.manual => {
                let queued = std::mem::take(&mut self.turn.pi.queued);
                if self.turn.interrupt.is_some() {
                    self.finish(json!({"status":"interrupted"}));
                } else if msg["aborted"] != true && !queued.is_empty() {
                    self.write(json!({"type":"clear_queue"}));
                    self.pi_send(&queued.join("\n\n"));
                } else if let Some(fields) = self.turn.error.take() {
                    self.fail(fields);
                } else if msg["aborted"] == true {
                    self.fail(model_error("pi stopped the turn before it ended", false));
                } else {
                    self.answer();
                    self.finish(json!({"status":"completed"}));
                }
            }
            _ => {}
        }
    }
}
