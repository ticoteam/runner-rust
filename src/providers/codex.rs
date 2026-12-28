use super::*;

mod compaction;
mod context;
pub(super) use compaction::Compaction;
mod failures;
#[cfg(test)]
mod frames;
mod park;
mod requirements;
mod retry;
mod windows;
pub(crate) use park::CodexPark;
pub(crate) use windows::CodexPlan;

#[derive(Default)]
pub(super) struct Session {
    // Each subagent belongs to the parent turn that first named it, even if
    // a later turn waits for it.
    children: HashMap<String, Option<String>>,
    pub(super) ended: HashSet<String>,
    retries: retry::Retries,
    standing: context::Standing,
    refusal: Option<String>,
    requirement: Option<String>,
    park: CodexPark,
    tokens: Option<[u64; 3]>,
    limits: CodexPlan,
    delivered: Vec<Value>,
    skill_roots: Vec<Value>,
    announced: bool,
    unarchived: bool,
    asked_again: bool,
    manual_compact: bool,
    replacement: Option<ResumeFailure>,
    voice: bool,
    resumed: bool,
}

/// The retry monitor can also interrupt a child thread. Only a receipt
/// for the main turn's own request lets release wait for a late end.
#[derive(Clone, Copy)]
pub(super) enum Interrupt {
    Requested(u64),
    Accepted(tokio::time::Instant),
}

#[derive(Clone, Copy)]
pub(crate) enum ResumeFailure {
    Missing,
    Busy,
    Refused,
}

impl ResumeFailure {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Missing => "not_found",
            _ => "resume_failed",
        }
    }

    pub(crate) fn detail(self) -> Option<&'static str> {
        match self {
            Self::Missing => None,
            Self::Busy => Some("app server busy"),
            Self::Refused => Some("Codex refused the resume request"),
        }
    }
}

fn policy() -> Value {
    json!({"granular":{"mcp_elicitations":true,"request_permissions":false,
        "rules":false,"sandbox_approval":false,"skill_approval":false}})
}

fn steer_closed(message: &str) -> bool {
    // Only a refusal that establishes the input was never written can
    // safely hand it back to the queue for a new turn.
    message.contains("turn already ended")
        || message.contains("no active turn to steer")
        || message.contains("cannot steer a compact turn")
        || message.contains("expected active turn id")
}

fn error_fields(error: &Value, terminal: bool) -> Value {
    let mut text = error["additionalDetails"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| error["message"].as_str().filter(|s| !s.is_empty()))
        .or_else(|| error.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            error
                .to_string()
                .replace("\":", "\": ")
                .chars()
                .take(500)
                .collect()
        });
    let info = &error["codexErrorInfo"];
    let kind = info
        .as_str()
        .or_else(|| info.as_object()?.keys().next().map(String::as_str))
        .or_else(|| error["type"].as_str().filter(|kind| *kind != "error"))
        .or_else(|| error["error"]["type"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace('_', "");
    let quota = kind.contains("ratelimit") || kind.contains("usagelimit");
    // Workspace discovery returns an I/O error with no structured status.
    let routing_refused = ["message", "additionalDetails"]
        .iter()
        .any(|key| string(&error[*key]).contains("workspace routing discovery unauthorized (401)"));
    let code = match string(info) {
        "usageLimitExceeded" | "rateLimitExceeded" => Some(429),
        "unauthorized" => Some(401),
        _ if routing_refused => Some(401),
        _ => info
            .as_object()
            .and_then(|o| o.values().find_map(|v| v["httpStatusCode"].as_u64())),
    };
    let lower = text.to_ascii_lowercase();
    let login_changed = lower.contains("since logged out or signed in to another account");
    if terminal
        && (code == Some(401) || kind == "unauthorized" || lower.contains("401 unauthorized"))
        && !login_changed
        && failure(&text)["auth_rejected"] != true
    {
        text.push_str(" (authentication_error)");
    } else if quota && (!is_limit(&text) || capacity::busy(&text)) {
        // Keep a structured plan limit out of the hub's busy-model path
        // even when its own message suggests a short retry.
        text.push_str(" (usage limit)");
    } else if !is_limit(&text) {
        if kind.contains("overloaded") {
            text.push_str(" (overloaded)");
        } else if code == Some(429) {
            text.push_str(" (status 429)");
        } else if code == Some(503) {
            text.push_str(" (status 503)");
        }
    }
    let mut fields = json!({"error":text,"limit":is_limit(&text)});
    if terminal && code == Some(429) {
        fields["code"] = json!("api_error_429");
        fields["class"] = json!("usage_limit");
        fields["limit"] = json!(true);
    } else if terminal && code == Some(401) && !login_changed {
        fields["code"] = json!("api_error_401");
        fields["class"] = json!("permission_error");
    }
    fields
}

impl Adapter {
    pub(crate) fn codex_replacement_prompt(
        &mut self,
        batch: &mut [Effect],
        render: impl FnOnce(ResumeFailure) -> String,
    ) {
        let Some(reason) = self.codex.replacement.take() else {
            return;
        };
        for effect in batch {
            if let Effect::Write(frame) = effect
                && frame["method"] == "turn/start"
                && frame["id"] == self.next
            {
                self.codex_replace(render(reason), &mut frame["params"]);
                break;
            }
        }
    }

    pub(crate) fn codex_compatible(&self, settings: &Value) -> bool {
        self.runtime != Runtime::Codex
            || (self.settings["model"] == settings["model"]
                && self.effort() == Self::effective_effort(settings))
    }

    pub(crate) fn refresh_codex_skills(&mut self, settings: &Value) {
        if self.runtime == Runtime::Codex {
            self.settings["skill_roots"] = settings["skill_roots"].clone();
        }
    }

    pub(super) fn codex_setting_roots(&self) -> bool {
        self.runtime == Runtime::Codex
            && self.pending.values().any(|m| *m == "skills/extraRoots/set")
    }

    fn codex_prepare(&mut self) {
        let roots = list(&self.settings["skill_roots"]);
        // Maintenance has no user prompt. Avoid retrying an unsupported
        // optional registration, but never leave stale installed roots.
        let compact = self.connected
            && self.turn.prompt.trim() == "/compact"
            && self.codex.skill_roots.is_empty();
        if !compact && self.codex.skill_roots != roots {
            self.request("skills/extraRoots/set", json!({"extraRoots":roots}));
        } else {
            self.codex_ready();
        }
    }

    fn codex_ready(&mut self) {
        if self.connected {
            self.codex_prompt();
        } else {
            self.codex_open();
        }
    }

    // Resident calls need an admitted thread before they can read the
    // hub's current call state. Defer all input until that read completes.
    pub(crate) fn open_voice(&mut self) -> Vec<Effect> {
        self.codex.standing.forget();
        let effects = self.begin("");
        self.codex.voice = true;
        effects
    }

    pub(crate) fn voice_resumed(&self) -> bool {
        self.codex.voice && self.codex.resumed
    }

    pub(super) fn codex_begin(&mut self) {
        self.codex.requirement = None;
        if self.connected && self.codex.retries.stalled() {
            self.fail(failure(
                "Codex has not finished interrupting a stalled turn",
            ));
        } else if self.settings["require_existing_session"] == true
            && (self.thread.is_none() || self.thread_id() != self.settings["thread_id"].as_str())
        {
            self.fail(failure("Codex continuation requires its original thread"));
        } else if self.connected {
            self.codex_prepare();
        } else {
            self.codex = Session {
                standing: self.codex.standing.reopened(),
                ..Default::default()
            };
            self.request("initialize",json!({
                "clientInfo":{"name":"tico-keeper","title":"Tico keeper","version":"0.1"},
                "capabilities":{"experimentalApi":true,"optOutNotificationMethods":["turn/diff/updated"]}
            }));
        }
    }

    fn codex_open(&mut self) {
        let limit = count(&self.settings["compact_at"]);
        let mut params = json!({
            "cwd":self.setting("cwd","."),"approvalPolicy":policy(),"approvalsReviewer":"user",
            "sandbox":"danger-full-access",
            "config":{"features.memories":false,"shell_environment_policy":{"inherit":"core","set":{}},
                "model_auto_compact_token_limit":if limit > 0 { limit } else { 250_000 }}
        });
        copy_nonempty(&mut params, "model", &self.settings["model"]);
        copy_nonempty(
            &mut params["config"],
            "model_verbosity",
            &self.settings["verbosity"],
        );
        if !self.effort().is_empty() {
            params["config"]["model_reasoning_effort"] = json!(self.effort());
        }
        if let crate::integrations::mcp::Launch::Codex(servers) = &self.mcp {
            params["config"]["mcp_servers"] = servers.clone();
        }
        if let Some(saved) = &self.thread {
            params["threadId"] = json!(saved);
            params["excludeTurns"] = json!(true);
            self.request("thread/resume", params);
        } else if let Some(parent) = self.settings["fork_from"].as_str() {
            params["threadId"] = json!(parent);
            self.request("thread/fork", params);
        } else {
            self.request("thread/start", params);
        }
    }

    fn codex_prompt(&mut self) {
        let text = self.turn.prompt.trim();
        let thread = json!({"threadId":self.thread});
        let (command, arg) = text.split_once(' ').unwrap_or((text, ""));
        match command {
            "/compact" => {
                if self.turn.maintenance.is_some() {
                    self.turn.maintenance = Some(Compaction::requested());
                } else {
                    self.codex.manual_compact = true;
                }
                self.request("thread/compact/start", thread);
            }
            "/review" => {
                let target = if arg.is_empty() {
                    json!({"type":"uncommittedChanges"})
                } else {
                    json!({"type":"custom","instructions":arg})
                };
                self.request(
                    "review/start",
                    json!({"threadId":self.thread,"target":target}),
                );
            }
            "/goal" if arg == "clear" => self.request("thread/goal/clear", thread),
            "/goal" if arg == "pause" => self.request(
                "thread/goal/set",
                json!({"threadId":self.thread,"status":"paused"}),
            ),
            "/goal" if !arg.is_empty() => {
                self.request(
                    "thread/goal/set",
                    json!({"threadId":self.thread,"status":"active","objective":arg}),
                );
            }
            _ => {
                self.codex_divide();
                self.codex_send();
            }
        }
    }

    pub(super) fn codex_send(&mut self) {
        let prompt = self
            .turn
            .prompt
            .strip_prefix("/goal ")
            .unwrap_or(&self.turn.prompt);
        let input = if prompt.is_empty() {
            json!([])
        } else {
            json!([{"type":"text","text":prompt}])
        };
        let mut params = json!({"threadId":self.thread,"input":input,"approvalPolicy":policy(),
            "approvalsReviewer":"user","summary":"auto","sandboxPolicy":{"type":"dangerFullAccess"}});
        copy_nonempty(&mut params, "cwd", &self.settings["cwd"]);
        if !self.effort().is_empty() {
            params["effort"] = json!(self.effort());
        }
        if let Some(model) = self.settings["model"].as_str().filter(|s| !s.is_empty()) {
            let mut mode = json!({"model":model});
            copy_nonempty(&mut mode, "reasoning_effort", &params["effort"]);
            params["model"] = json!(model);
            params["collaborationMode"] = json!({"mode":"default","settings":mode});
        }
        if let Some(context) = self.codex.standing.value() {
            params["additionalContext"] = context;
        }
        self.request("turn/start", params);
    }

    pub(crate) fn codex_stop_deadline(&self) -> Option<tokio::time::Instant> {
        match self.turn.codex_stop {
            Some(Interrupt::Accepted(until)) if self.active() && self.codex_parkable() => {
                Some(until)
            }
            _ => None,
        }
    }

    fn codex_response(&mut self, msg: &Value) {
        let Some(key) = msg["id"].as_u64() else {
            return;
        };
        let Some(method) = self.pending.remove(&key) else {
            return;
        };
        if method == "turn/interrupt"
            && matches!(self.turn.codex_stop, Some(Interrupt::Requested(request)) if request == key)
            && msg["error"].is_null()
            && msg["result"].is_object()
            && (msg["result"].get("turnId").is_none()
                || msg["result"]["turnId"].as_str() == self.turn_id())
        {
            self.turn.codex_stop = Some(Interrupt::Accepted(
                tokio::time::Instant::now() + std::time::Duration::from_secs(15),
            ));
        }
        if method == "turn/steer"
            && let Some(mid) = self.turn.steering.remove(&key)
            && msg["error"].is_null()
            && msg["result"].is_object()
            && msg["result"]["turnId"].as_str() == self.turn.id.as_deref()
        {
            self.turn.accepted_steers.push(mid);
        }
        if msg["error"].is_null()
            && let Some(thread) = self.thread.as_deref()
        {
            let status = match method {
                "thread/goal/set" => msg["result"]["goal"]["status"].clone(),
                "thread/goal/clear" => json!("cleared"),
                _ => Value::Null,
            };
            self.codex.park.goal(thread, &status);
        }
        if matches!(method, "thread/goal/set" | "thread/goal/clear")
            && self.turn.interrupt.is_some()
        {
            return;
        }
        if !msg["error"].is_null() && method != "skills/extraRoots/set" {
            if self.codex_requirement_refused(method, &msg["error"]) {
                return;
            }
            let fields = error_fields(&msg["error"], true);
            let text = string(&fields["error"]).to_ascii_lowercase();
            match method {
                "thread/resume" if text.contains("archived") && !self.codex.unarchived => {
                    self.codex.unarchived = true;
                    self.request("thread/unarchive", json!({"threadId":self.thread}));
                }
                "thread/resume"
                    if self.settings["require_existing_session"] != true
                        && (self.codex.voice
                            || (fields["limit"] != true
                                && fields["code"] != "api_error_401"
                                && failure(&text)["auth_rejected"] != true
                                && self.turn.prompt.trim() != "/compact")) =>
                {
                    if !self.codex.voice {
                        let reason = if text.contains("not found") || text.contains("no rollout") {
                            ResumeFailure::Missing
                        } else if !self.codex.asked_again {
                            self.codex.asked_again = true;
                            self.codex_open();
                            return;
                        } else if text.contains("app server busy") {
                            ResumeFailure::Busy
                        } else {
                            ResumeFailure::Refused
                        };
                        let note = match reason.detail() {
                            None => "The previous Codex thread is not on this computer. Starting a new session.".to_owned(),
                            Some(detail) => format!("The previous Codex thread could not be resumed ({detail}). Starting a new session."),
                        };
                        self.emit("diagnostic", json!({"text":note}));
                        self.codex.replacement = Some(reason);
                    }
                    self.thread = None;
                    self.confirmed = false;
                    self.codex_open();
                }
                "turn/steer" if steer_closed(&text) => self.emit("steer_refused", fields),
                "turn/interrupt" => self.emit("error", fields),
                "thread/goal/set" if self.goal_fallback(&fields) => self.codex_send(),
                "thread/goal/set" if self.turn.prompt == "/goal pause" => {
                    self.request("thread/goal/clear", json!({"threadId":self.thread}))
                }
                _ => self.fail(fields),
            }
            return;
        }
        let result = &msg["result"];
        match method {
            "initialize" => {
                if !self.codex_negotiate(&result["userAgent"]) {
                    return;
                }
                self.write(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
                self.codex_prepare();
            }
            "skills/extraRoots/set" => {
                if msg.get("error").is_none() && msg.get("result").is_some() {
                    self.codex.skill_roots = list(&self.settings["skill_roots"]).to_vec();
                } else if !self.codex.skill_roots.is_empty() {
                    // An older server with no extra roots can continue without
                    // them. A reused server might still expose the last set.
                    self.connected = false;
                    self.fail(failure("Codex could not replace the previous skill roots"));
                    return;
                }
                if self.active() && self.turn.interrupt.is_none() {
                    self.codex_ready();
                }
            }
            "thread/unarchive" => self.codex_open(),
            "thread/start" | "thread/resume" | "thread/fork" => {
                if let Some(tid) = result["thread"]["id"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    if (method == "thread/fork" && self.settings["fork_from"] == tid)
                        || (self.codex.voice
                            && method == "thread/resume"
                            && self.thread_id() != Some(tid))
                        || ((self.settings["require_existing_session"] == true
                            || self.turn.maintenance.is_some())
                            && self.thread_id() != Some(tid))
                    {
                        self.fail(failure("Codex returned an unexpected thread"));
                        return;
                    }
                    if self.thread_id() != Some(tid) {
                        self.confirmed = false;
                    }
                    self.thread = Some(tid.to_owned());
                    self.connected = true;
                    if self.codex.voice {
                        self.codex.resumed = method == "thread/resume";
                        self.turn.active = false;
                    } else {
                        self.codex_prompt();
                    }
                } else {
                    self.fail(failure("Codex returned no thread id"));
                }
            }
            "turn/start" | "review/start" => {
                if let Some(turn) = result["turn"]["id"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    if self.codex.ended.contains(turn)
                        || self.turn_id().is_some_and(|known| known != turn)
                    {
                        self.fail(failure("Codex returned an unexpected turn"));
                        return;
                    }
                    self.turn.id = Some(turn.to_owned());
                    self.turn.capacity = capacity::Retry::None;
                } else {
                    self.fail(failure("Codex returned no turn id"));
                }
            }
            "thread/goal/set" if self.turn.prompt != "/goal pause" => self.codex_send(),
            "thread/compact/start" if self.turn.maintenance.is_some() => {
                self.compaction_accepted();
            }
            "thread/goal/clear" | "thread/goal/set" | "thread/compact/start" => {
                self.turn.id = Some(id());
                self.finish(json!({"status":"completed"}));
            }
            _ => {}
        }
    }

    pub(super) fn codex_receive(&mut self, msg: &Value) {
        if self.codex.refusal.is_some() {
            return;
        }
        let Some(method) = msg["method"].as_str() else {
            self.codex_response(msg);
            return;
        };
        let p = &msg["params"];
        if !msg["id"].is_null() {
            // Keep human questions out of the unattended approval path.
            let result = match method {
                "mcpServer/elicitation/request" => json!({"action":"cancel","content":null}),
                "item/tool/requestUserInput" => json!({"answers":{}}),
                "item/permissions/requestApproval" => json!({"permissions":{},"scope":"turn"}),
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    json!({"decision":"decline"})
                }
                _ => {
                    self.write(json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"Unsupported request"}}));
                    return;
                }
            };
            self.write(json!({"jsonrpc":"2.0","id":msg["id"],"result":result}));
            return;
        }
        let tid = p["threadId"].as_str();
        let turn = p["turnId"].as_str().or_else(|| p["turn"]["id"].as_str());
        // The keeper needs these facts even from frames this turn ignores.
        self.codex.park.observe(method, p);
        if self.codex_setting_roots() && method != "account/rateLimits/updated" {
            return;
        }
        if !self.connected
            && (self.codex.voice || self.settings["require_existing_session"] == true)
        {
            // Only the matching thread/resume response can establish a
            // required session. Notifications can precede its rejection.
            return;
        }
        if method == "thread/started" {
            let thread = &p["thread"];
            let parent = thread["parentThreadId"].as_str().or_else(|| {
                thread
                    .pointer("/source/subAgent/thread_spawn/parent_thread_id")
                    .and_then(Value::as_str)
            });
            if let Some(key) = thread["id"].as_str().filter(|s| !s.trim().is_empty()) {
                if parent.is_some_and(|v| {
                    self.thread_id() == Some(v) || self.codex.children.contains_key(v)
                }) && self.thread_id() != Some(key)
                {
                    self.codex_adopt(parent, key);
                } else if self.thread.is_none() && parent.is_none() {
                    self.thread = Some(key.to_owned());
                }
            }
            return;
        }
        let child = tid.filter(|v| self.codex.children.contains_key(*v));
        if let Some(thread) = child {
            if let Some(key) = turn {
                self.observe_codex_retry(thread, key, method, p);
            }
            if matches!(method, "item/completed" | "item/started") {
                self.codex_item(&p["item"], method == "item/completed", child);
            }
            return;
        }
        if tid.is_some() && self.thread.is_some() && tid != self.thread_id() {
            return;
        }
        if let (Some(thread), Some(key)) = (tid, turn)
            && self.thread_id() == Some(thread)
            && (self.turn_id() == Some(key) || method == "turn/completed")
        {
            self.observe_codex_retry(thread, key, method, p);
        }
        if turn.is_some_and(|v| self.codex.ended.contains(v)) {
            return;
        }
        if self.observe_compaction(method, p, tid, turn) {
            return;
        }
        if self.active() && self.turn.id.is_some() && turn.is_some() && turn != self.turn_id() {
            return;
        }
        // Never let an idle notification or a late terminal frame establish
        // a primer. A matching turn/started can precede the RPC response.
        if self.codex.voice
            && (turn.is_some() || matches!(method, "turn/completed" | "turn/started"))
            && (!self.active()
                || tid != self.thread_id()
                || turn.is_none_or(|id| id.trim().is_empty())
                || (method != "turn/started" && turn != self.turn_id()))
        {
            return;
        }
        if self.goal_event(msg) {
            return;
        }
        match method {
            "turn/started" => {
                if tid.is_none_or(|id| id.trim().is_empty())
                    || turn.is_none_or(|id| id.trim().is_empty())
                {
                    return;
                }
                if self.capacity_start_pending() {
                    if !self.active() || tid != self.thread_id() {
                        return;
                    }
                    self.turn.capacity = capacity::Retry::None;
                }
                if !self.active() {
                    self.turn = Turn {
                        active: true,
                        ..Default::default()
                    };
                }
                self.thread = tid.map(str::to_owned).or_else(|| self.thread.take());
                self.turn.id = turn.map(str::to_owned);
                self.codex.delivered.clear();
                self.goal_started();
                self.emit("status", json!({"state":"active","tool_events":true}));
                if !self.codex.announced {
                    self.codex.announced = true;
                    self.confirmed = true;
                    self.emit("thread_confirmed", json!({"session_id":self.thread}));
                }
            }
            "thread/status/changed" => self.out.push(event(
                "status",
                tid,
                None,
                json!({"state":p["status"]["type"]}),
            )),
            "item/agentMessage/delta" => self.emit("delta", json!({"text":p["delta"]})),
            "item/started" | "item/completed" => {
                self.codex_item(&p["item"], method == "item/completed", None)
            }
            "thread/tokenUsage/updated" => self.codex_tokens(&p["tokenUsage"]),
            "account/rateLimits/updated" => self.codex_limits(p),
            "error" if p["willRetry"] == true || turn.is_none() => {
                self.out
                    .push(event("error", tid, turn, error_fields(&p["error"], false)));
            }
            "turn/completed" | "error" => {
                if self.turn.capacity == capacity::Retry::Eligible {
                    self.turn.capacity = capacity::Retry::None;
                }
                let matched = self.active()
                    && self.connected
                    && tid == self.thread_id()
                    && turn.is_some_and(|v| !v.trim().is_empty())
                    && turn == self.turn_id();
                if let Some(key) = turn {
                    self.codex.ended.insert(key.to_owned());
                    self.turn.id = Some(key.to_owned());
                }
                self.turn.active = true;
                if method == "error" || p["turn"]["status"] == "failed" {
                    let source = if method == "error" { p } else { &p["turn"] };
                    let mut fields = error_fields(&source["error"], true);
                    if fields["limit"] == true
                        && fields["class"] != "permission_error"
                        && capacity::busy(string(&fields["error"]))
                    {
                        fields["capacity"] = json!(true);
                        if matched {
                            self.turn.capacity = capacity::Retry::Eligible;
                        }
                    }
                    self.fail(fields);
                } else {
                    self.finish(
                        json!({"status":p["turn"]["status"].as_str().unwrap_or("completed")}),
                    );
                }
            }
            _ => {}
        }
    }

    fn codex_tokens(&mut self, usage: &Value) {
        let fields = |v: &Value| {
            [
                count(&v["inputTokens"]),
                count(&v["cachedInputTokens"]),
                count(&v["outputTokens"]),
            ]
        };
        let total = &usage["total"];
        let numbers = fields(total);
        let added = match self.codex.tokens.replace(numbers) {
            Some(prev) => [0, 1, 2].map(|i| numbers[i].saturating_sub(prev[i])),
            None => fields(&usage["last"]),
        };
        self.emit("tokens",json!({"input":total["inputTokens"],"output":total["outputTokens"],
            "total":total["totalTokens"],"usage":{"input":added[0],"cached":added[1],"output":added[2]}}));
    }

    fn codex_skills(&mut self, item: &Value) {
        let id = string(&item["id"]);
        if id.is_empty() || !self.active() || self.turn_id().is_none() {
            return;
        }
        for entry in list(&item["content"]) {
            let name = string(&entry["name"]);
            if entry["type"] != "skill" || !crate::services::valid_skill_name(name) {
                continue;
            }
            let call = format!("skill:{id}:{name}");
            if self.turn.seen.insert(call.clone()) {
                self.emit(
                    "tool",
                    json!({"tool":"Skill","item_id":call,"parent_id":null,
                    "status":"started","summary":"","skill":name}),
                );
                self.emit(
                    "tool",
                    json!({"tool":"Skill","item_id":call,"parent_id":null,
                    "status":"completed"}),
                );
            }
        }
    }

    fn codex_adopt(&mut self, parent: Option<&str>, child: &str) {
        if child.trim().is_empty() || self.thread_id() == Some(child) {
            return;
        }
        let owner = match parent.and_then(|key| self.codex.children.get(key)) {
            Some(turn) => turn.clone(),
            None => self.turn.id.clone(),
        };
        self.codex.children.entry(child.to_owned()).or_insert(owner);
    }

    fn codex_item(&mut self, item: &Value, done: bool, parent: Option<&str>) {
        let kind = string(&item["type"]);
        if kind == "userMessage" {
            if parent.is_none() {
                if let Some(id) = item["clientId"].as_str() {
                    self.turn.recorded_inputs.insert(id.to_owned());
                }
                self.codex_skills(item);
            }
            return;
        }
        let item_id = string(&item["id"]);
        if !item_id.is_empty()
            && !self
                .turn
                .seen
                .insert(format!("{parent:?}/{item_id}/{done}"))
        {
            return;
        }
        if kind == "agentMessage" {
            if done && parent.is_none() {
                if item["phase"] != "commentary" {
                    self.turn.reply = string(&item["text"]).to_owned();
                }
                let mut message = json!({"item_id":item_id,"text":item["text"],"final":item["phase"]=="final_answer"});
                if item["phase"] == "commentary" {
                    message["progress"] = json!(true);
                }
                self.emit("message", message);
            }
            return;
        }
        if kind == "subAgentActivity" {
            let child = string(&item["agentThreadId"]);
            if child.trim().is_empty() || self.thread_id() == Some(child) {
                return;
            }
            self.codex_adopt(parent, child);
            let status = &item["kind"];
            self.emit("tool",json!({"item_id":format!("agent:{child}"),"parent_id":parent,"tool":"subagent","status":status,
                "subagent":{"id":child,"parent_id":parent,"type":item["agentPath"],"model":item["model"],"status":status}}));
            return;
        }
        let tool = match kind {
            "" | "reasoning" | "contextCompaction" | "plan" => return,
            "commandExecution" => "shell".to_owned(),
            "fileChange" => "apply_patch".to_owned(),
            "mcpToolCall" => format!(
                "mcp__{}__{}",
                string(&item["server"]),
                string(&item["tool"])
            ),
            "collabAgentToolCall" => {
                for child in list(&item["receiverThreadIds"])
                    .iter()
                    .filter_map(Value::as_str)
                {
                    self.codex_adopt(parent, child);
                }
                string(&item["tool"]).to_owned()
            }
            "dynamicToolCall" => item["tool"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(kind)
                .to_owned(),
            "webSearch" => "web_search".to_owned(),
            "imageView" => "view_image".to_owned(),
            "functionCall" | "functionCallOutput" => {
                let name = string(&item["name"]);
                item["namespace"]
                    .as_str()
                    .map_or_else(|| name.into(), |ns| format!("{ns}__{name}"))
            }
            _ => kind.to_owned(),
        };
        let status = if !done {
            "started"
        } else if item["status"] == "declined" {
            "declined"
        } else if item["status"] == "failed"
            || item["exitCode"].as_i64().is_some_and(|n| n != 0)
            || !item["error"].is_null()
        {
            "failed"
        } else {
            "completed"
        };
        let mut fields = json!({"item_id":item_id,"parent_id":parent,"status":status,"tool":tool});
        if kind == "commandExecution" {
            let labels = shell_fields(string(&item["command"]));
            fields["reads_only"] = labels["reads_only"].clone();
            fields["outside_actions"] = labels["outside_actions"].clone();
            if !done {
                fields["summary"] = labels["summary"].clone();
            }
        } else if !done {
            fields["summary"] = if kind == "fileChange" {
                let paths: Vec<_> = list(&item["changes"])
                    .iter()
                    .filter_map(|v| v["path"].as_str())
                    .collect();
                json!(paths.join(" ").chars().take(120).collect::<String>())
            } else if kind == "imageView" {
                json!(tool_summary(&json!({"path":item["path"]})))
            } else {
                json!("")
            };
        }
        let owner = parent
            .and_then(|key| self.codex.children.get(key))
            .cloned()
            .flatten();
        // A subagent can outlive its turn. Its late failure says nothing
        // about the attempt that happens to be reading the stream now.
        let earlier = owner
            .as_ref()
            .is_some_and(|turn| self.codex.ended.contains(turn));
        let failed =
            status == "failed" || done && item["exitCode"].as_i64().is_some_and(|n| n != 0);
        let detail = (failed && !earlier).then(|| self.codex_failure(item, &tool));
        let turn = owner.or_else(|| self.turn.id.clone());
        self.out.push(event(
            "tool",
            self.thread.as_deref(),
            turn.as_deref(),
            fields,
        ));
        if let Some(detail) = detail {
            self.emit("diagnostic", json!({"failed_tool":detail}));
        }
    }
}
