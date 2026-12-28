use super::*;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Stream {
    tools: HashMap<String, Call>,
    thought_at: Option<Instant>,
    progress: Option<Progress>,
    tasks: HashSet<String>,
    follow_up: bool,
    awaiting_echo: Option<String>,
    last_message: Option<(String, String)>,
    rejected: bool,
    usage: Usage,
}

struct Call {
    fields: Value,
    awaiting_input: bool,
}

// Claude 5.1+ can place an introduction immediately after a thinking block.
// Remember only the message id for the first block, never its contents.
struct Progress {
    message: String,
    line: Option<String>,
}

fn has_progress_lines(model: &str) -> bool {
    let Some(version) = model.strip_prefix("claude-") else {
        return false;
    };
    let mut parts = version.split('-');
    let family = parts.next().unwrap_or_default();
    if family.is_empty() || !family.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    match parts.next().and_then(|s| s.parse::<u32>().ok()) {
        Some(5) => parts
            .next()
            .filter(|s| s.len() <= 2) // A date after the major version is not a minor.
            .and_then(|s| s.parse::<u8>().ok())
            .is_some_and(|minor| minor >= 1),
        Some(major) => major > 5,
        None => false,
    }
}

fn skill_label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name.bytes().enumerate().all(|(i, byte)| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || (i > 0 && b"._-".contains(&byte))
        })
}

#[derive(Default)]
struct Usage {
    requests: Vec<[u64; 5]>,
    positions: HashMap<String, usize>,
    streams: HashMap<String, usize>,
    billed: usize,
    totals: [u64; 4],
    hour: Option<u64>,
    unsplit: bool,
    cost: Option<f64>,
    unpriced: bool,
}

// A connected child reports session totals across turns. Keep its last
// reading separate from the per-turn request list, even after a reset.
#[derive(Default)]
pub(super) struct Meter {
    usd: Option<f64>,
    models: HashMap<String, [u64; 4]>,
}

impl Meter {
    fn zero() -> Self {
        Self {
            usd: Some(0.0),
            ..Default::default()
        }
    }

    fn read(result: &Value, price_key: &str) -> Self {
        let usd = result[price_key]
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0);
        let mut models = HashMap::new();
        if let Some(rows) = result["modelUsage"].as_object() {
            for (name, row) in rows {
                let counters = [
                    "inputTokens",
                    "cacheReadInputTokens",
                    "outputTokens",
                    "cacheCreationInputTokens",
                ]
                .map(|key| count(&row[key]));
                models.insert(name.clone(), counters);
            }
        }
        Self { usd, models }
    }

    fn restore(settings: &mut Value, source: &str) -> Option<Self> {
        // Consume a synthetic snapshot once. A later process needs a new
        // snapshot even if it resumes the same session. Never resolve paths.
        let snapshot = settings
            .get_mut("synthetic_integrations")?
            .get_mut("claude_transcripts")?
            .as_object_mut()?
            .remove(source)?;
        let bytes = snapshot.as_str()?.as_bytes();
        let start = bytes.len().saturating_sub(8 << 20);
        let mut tail = &bytes[start..];
        if start > 0 {
            // The tail may begin inside a line or a multi-byte character.
            let newline = tail.iter().position(|&byte| byte == b'\n')?;
            tail = &tail[newline + 1..];
        }
        for line in std::str::from_utf8(tail).ok()?.lines().rev() {
            if line.len() > 256 << 10 || !line.contains("cost-state") {
                continue;
            }
            let record: Value = serde_json::from_str(line).ok()?;
            if record["type"] == "cost-state" {
                return Some(Self::read(&record, "totalCostUSD"));
            }
        }
        // A complete transcript without a checkpoint starts from zero.
        // An incomplete tail may hide an earlier checkpoint.
        (start == 0).then(Self::zero)
    }

    fn growth(&self, previous: &Self, used: u64) -> Option<(f64, [u64; 4])> {
        let change = self.usd? - previous.usd?;
        if change < -1e-9 || !previous.models.keys().all(|k| self.models.contains_key(k)) {
            return None;
        }
        // Compare each counter before combining models or folding writes
        // into input. Growth in one must not mask a reset in another.
        let mut added = [0_u64; 4];
        for (model, row) in &self.models {
            let old = previous.models.get(model).copied().unwrap_or_default();
            for (i, sum) in added.iter_mut().enumerate() {
                *sum = sum.checked_add(row[i].checked_sub(old[i])?)?;
            }
        }
        added[0] = added[0].checked_add(added[3])?;
        if !self.models.is_empty() && total(added) < used {
            return None;
        }
        Some((change.max(0.0), added))
    }
}

// The first count already includes writes.
fn total([input, cached, output, _]: [u64; 4]) -> u64 {
    input.saturating_add(cached).saturating_add(output)
}

fn amounts(u: &Value) -> [u64; 4] {
    let writes = count(&u["cache_creation_input_tokens"]);
    [
        count(&u["input_tokens"]).saturating_add(writes),
        count(&u["cache_read_input_tokens"]),
        count(&u["output_tokens"]),
        writes,
    ]
}

impl Usage {
    // Several blocks for one message may repeat the running counts. The
    // final delta has no message id, so associate it with its parent stream.
    fn record(&mut self, frame: &Value) {
        let parent = string(&frame["parent_tool_use_id"]);
        let msg = match (string(&frame["type"]), string(&frame["event"]["type"])) {
            ("assistant", _) => &frame["message"],
            ("stream_event", "message_start") => &frame["event"]["message"],
            ("stream_event", "message_delta") => &frame["event"],
            _ => return,
        };
        if !msg["usage"].is_object() {
            return;
        }
        let tokens = amounts(&msg["usage"]);
        if total(tokens) == 0 {
            return;
        }
        if let Some(mid) = msg["id"].as_str() {
            let index = self.positions.entry(mid.into()).or_insert_with(|| {
                self.requests
                    .push([0, 0, 0, 0, u64::from(parent.is_empty())]);
                self.requests.len() - 1
            });
            self.streams.insert(parent.into(), *index);
        }
        if let Some(&i) = self.streams.get(parent) {
            for (before, n) in self.requests[i].iter_mut().zip(tokens) {
                *before = (*before).max(n);
            }
        }
    }

    fn pending(&self) -> [u64; 4] {
        let mut counts = [0_u64; 4];
        for request in &self.requests[self.billed..] {
            for (sum, n) in counts.iter_mut().zip(request) {
                *sum = sum.saturating_add(*n);
            }
        }
        counts
    }

    fn bill(&mut self, result: &Value, meter: &mut Meter) {
        let u = &result["usage"];
        let reported = amounts(u);
        let used = total(reported);
        let previous = std::mem::replace(meter, Meter::read(result, "total_cost_usd"));
        let growth = meter.growth(&previous, used);
        if let Some((price, _)) = growth {
            self.cost = Some(self.cost.unwrap_or_default() + price);
        } else if meter.usd.is_some_and(|n| n > 0.0) {
            self.unpriced = true;
        }
        // Compaction may expose only model counters. A cut-short request
        // may expose only stream counts. Neither reports a cache lifetime.
        let (tokens, hour) = if used > 0 {
            let hour = u["cache_creation"]["ephemeral_1h_input_tokens"].as_u64();
            (reported, hour)
        } else {
            let recovered = growth
                .map(|(_, counts)| counts)
                .filter(|counts| total(*counts) > 0)
                .unwrap_or_else(|| self.pending());
            (recovered, None)
        };
        for (sum, n) in self.totals.iter_mut().zip(tokens) {
            *sum = sum.saturating_add(n);
        }
        if let Some(w) = hour {
            self.hour = Some(self.hour.unwrap_or_default().saturating_add(w));
        } else if tokens[3] != 0 {
            self.unsplit = true;
        }
        self.billed = self.requests.len();
    }

    fn event(&self) -> Option<Value> {
        let mut totals = self.totals;
        let pending = self.pending();
        for (sum, n) in totals.iter_mut().zip(pending) {
            *sum = sum.saturating_add(n);
        }
        let [plain, cached, output, writes] = totals;
        let input = plain.saturating_add(cached);
        let total = input.saturating_add(output);
        if total == 0 {
            return None;
        }
        let requests: Vec<_> = self
            .requests
            .iter()
            .map(|t| [t[0], t[1], t[2], t[4]])
            .collect();
        let mut fields = json!({"input":input,"output":output,"total":total,
            "cost_usd":self.cost.filter(|_| !self.unpriced && pending == [0; 4]),
            "usage":{"input":input,"cached":cached,"cache_write":writes,"output":output,"requests":requests}});
        if let Some(hour) = self.hour.filter(|_| !self.unsplit && pending[3] == 0) {
            fields["usage"]["cache_write_1h"] = json!(hour);
        }
        Some(fields)
    }
}

// Claude uses its own default window unless the turn supplies a positive
// token count. Keep integer precision before truncating fractional numbers.
fn compact_window(value: &Value) -> Option<i64> {
    let tokens = match value {
        Value::String(raw) => raw.trim().parse().ok()?,
        Value::Bool(true) => 1,
        _ => value
            .as_i64()
            .or_else(|| value.as_f64().map(|n| n as i64))?,
    };
    (tokens > 0).then_some(tokens)
}

impl Adapter {
    fn claude_memory_dir(&self) -> Option<&str> {
        self.settings["memory_dir"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
    }

    pub(super) fn claude_environment(&self, cmd: &mut tokio::process::Command) {
        const DISABLE_MEMORY: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";
        if self.claude_memory_dir().is_some() {
            cmd.env_remove(DISABLE_MEMORY);
        } else {
            cmd.env(DISABLE_MEMORY, "1");
        }
        if let Some(tokens) = compact_window(&self.settings["compact_at"]) {
            cmd.env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", tokens.to_string());
        }
    }

    // A second --settings would replace the first. Keep the wire order and
    // spacing stable, with serde handling all escaping of user-supplied text.
    fn claude_settings(&self) -> String {
        let mut fields = vec![r#""showThinkingSummaries": true"#.to_owned()];
        if let Some(dir) = self.claude_memory_dir() {
            fields.push(format!(r#""autoMemoryDirectory": {}"#, json!(dir)));
        }
        let style = self.setting("output_style", "Default");
        if !style.eq_ignore_ascii_case("default") {
            fields.push(format!(r#""outputStyle": {}"#, json!(style)));
        }
        format!("{{{}}}", fields.join(", "))
    }

    pub(super) fn claude_args(&self) -> Vec<String> {
        let mut args = [
            "-p",
            "--input-format",
            "stream-json",
            "--replay-user-messages",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--setting-sources",
            "project,local",
        ]
        .map(str::to_owned)
        .to_vec();
        if self.settings["managed_mcp"] != true {
            args.push("--strict-mcp-config".into());
        }
        args.extend(
            [
                "--permission-mode",
                self.setting("permission_mode", "bypassPermissions"),
                "--disallowedTools",
                "AskUserQuestion",
            ]
            .map(str::to_owned),
        );
        if let crate::integrations::mcp::Launch::Claude(config) = &self.mcp {
            args.extend(["--mcp-config".into(), config.clone()]);
        }
        for dir in list(&self.settings["add_dirs"])
            .iter()
            .filter_map(Value::as_str)
        {
            args.extend(["--add-dir".into(), dir.into()]);
        }
        let model = self.setting("model", "default");
        if model != "default" && !model.to_ascii_lowercase().starts_with("gpt-") {
            args.extend(["--model".into(), model.into()]);
        }
        let effort = self.effort().to_ascii_lowercase();
        if matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
            && self.settings["supports_effort"] != false
        {
            args.extend(["--effort".into(), effort]);
        }
        if self.settings["thinking_display"] == true {
            args.extend(["--thinking-display".into(), "summarized".into()]);
        }
        args.extend(["--settings".into(), self.claude_settings()]);
        if !self.confirmed
            && let Some(source) = self.settings["fork_from"].as_str()
        {
            args.extend(["--resume".into(), source.into(), "--fork-session".into()]);
        }
        args.push(
            if self.confirmed {
                "--resume"
            } else {
                "--session-id"
            }
            .into(),
        );
        args.push(self.thread.clone().unwrap_or_default());
        args
    }

    pub(super) fn claude_begin(&mut self, prompt: &str) {
        let mut status = json!({"state":"active","tool_events":true,"warm":self.connected});
        if !self.connected {
            status["warm_miss"] = json!("not_reused");
            let source = if self.confirmed {
                self.thread.clone()
            } else {
                self.settings["fork_from"].as_str().map(str::to_owned)
            };
            self.claude_meter = match source {
                Some(id) => Meter::restore(&mut self.settings, &id).unwrap_or_default(),
                None => Meter::zero(),
            };
        }
        self.emit("status", status);
        self.claude_input(prompt, false);
        self.connected = true;
    }

    pub(super) fn claude_message(prompt: &str) -> Value {
        json!({"type":"user","uuid":id(),"message":{"role":"user","content":[{"type":"text","text":prompt}]}})
    }

    pub(super) fn claude_input(&mut self, prompt: &str, steer: bool) {
        let mut frame = Self::claude_message(prompt);
        if steer {
            frame["priority"] = json!("next");
        } else if self.connected {
            self.turn.claude.awaiting_echo = frame["uuid"].as_str().map(str::to_owned);
        }
        self.write(frame);
    }

    pub(super) fn claude_receive(&mut self, frame: &Value) {
        if let Some(expected) = &self.turn.claude.awaiting_echo {
            if frame["type"] != "user" || frame["uuid"].as_str() != Some(expected.as_str()) {
                return;
            }
            self.turn.claude.awaiting_echo = None;
        }
        if self.goal_event(frame) {
            return;
        }
        self.turn.claude.usage.record(frame);
        let parent = frame["parent_tool_use_id"]
            .as_str()
            .filter(|s| !s.is_empty());
        let main = parent.is_none();
        let msg = &frame["message"];
        match string(&frame["type"]) {
            "system" if main && frame["subtype"] == "compact_boundary" => self.compacted(),
            "system" => self.claude_system(frame),
            "stream_event" => self.claude_stream(&frame["event"], parent),
            "assistant" => {
                let blocks = list(&msg["content"]);
                for block in blocks {
                    if main {
                        self.claude_progress(msg, block);
                    }
                    if block["type"] == "tool_use" {
                        self.claude_tool(block, parent, false);
                    }
                }
                if main {
                    self.turn.context = msg["usage"]
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .map(|_| {
                            let [input, cached, output, _] = amounts(&msg["usage"]);
                            input.saturating_add(cached).saturating_add(output)
                        });
                    let start = blocks
                        .iter()
                        .rposition(|b| b["type"] == "tool_use")
                        .map_or(0, |i| i + 1);
                    let words = |slice: &[Value]| -> String {
                        slice
                            .iter()
                            .filter(|b| b["type"] == "text")
                            .map(|b| string(&b["text"]))
                            .collect()
                    };
                    let mut text = words(&blocks[start..]);
                    let progress = start > 0 && text.is_empty();
                    if progress {
                        text = words(&blocks[..start]);
                    }
                    if start > 0 {
                        self.turn.reply.clear();
                    }
                    if frame["error"] == "rate_limit" || frame["api_error"] == "usage_limit_reached"
                    {
                        self.claude_limits(&frame["api_error_params"]["rate_limit_info"]);
                        self.turn.claude.rejected = true;
                    }
                    if !text.is_empty() {
                        let key = (string(&msg["id"]).to_owned(), text.clone());
                        if self.turn.claude.last_message.as_ref() != Some(&key) {
                            self.turn.claude.last_message = Some(key);
                            let mut fields = json!({"text":text,"item_id":msg["id"],"final":false});
                            if progress {
                                fields["progress"] = json!(true);
                            } else {
                                self.turn.reply = text.clone();
                            }
                            self.emit("message", fields);
                        }
                        if !frame["error"].is_null() {
                            self.turn.error = Some(failure(&text));
                        }
                    }
                }
            }
            "user" => {
                let result = &frame["tool_use_result"];
                for b in list(&msg["content"])
                    .iter()
                    .filter(|b| b["type"] == "tool_result")
                {
                    let key = string(&b["tool_use_id"]);
                    if result["status"] == "async_launched"
                        || result["backgroundTaskId"].is_string()
                    {
                        self.background_tool(key);
                    } else {
                        let failed = b["is_error"] == true || result["interrupted"] == true;
                        self.end_tool(key, if failed { "failed" } else { "completed" }, result);
                    }
                }
            }
            "rate_limit_event" => self.claude_limits(&frame["rate_limit_info"]),
            "result" if main => self.claude_result(frame),
            "control_response"
                if self.turn.interrupt.is_some()
                    && frame["response"]["request_id"].as_str()
                        == self.turn.interrupt.as_deref() =>
            {
                self.claude_exit()
            }
            _ => {}
        }
    }

    fn claude_stream(&mut self, event: &Value, parent: Option<&str>) {
        let block = &event["content_block"];
        let delta = &event["delta"];
        let kind = string(&event["type"]);
        let start = kind == "content_block_start";
        if start && block["type"] == "tool_use" {
            // These tools need completed input for their labels or lifecycle.
            if !matches!(
                string(&block["name"]),
                "" | "Bash" | "Skill" | "Task" | "Agent" | "Monitor"
            ) {
                self.claude_tool(block, parent, true);
            }
            return;
        }
        if parent.is_some() {
            return;
        }
        if kind == "message_start" {
            self.claude_progress_boundary(&event["message"]);
        } else if kind == "content_block_delta" && delta["type"] == "text_delta" {
            if let Some(text) = delta["text"].as_str().filter(|s| !s.is_empty()) {
                self.emit("delta", json!({"delta_kind":"text","text":text}));
            }
        } else if (start && block["type"] == "thinking")
            || (kind == "content_block_delta" && delta["type"] == "thinking_delta")
        {
            let now = Instant::now();
            let last = &mut self.turn.claude.thought_at;
            if start || last.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(10)) {
                *last = Some(now);
                self.emit("delta", json!({"delta_kind":"thought","text":""}));
            }
        }
    }

    fn claude_progress_boundary(&mut self, message: &Value) {
        let pending = &mut self.turn.claude.progress;
        if pending.as_ref().is_some_and(|p| message["id"] != p.message) {
            *pending = None;
        }
    }

    fn claude_progress(&mut self, message: &Value, block: &Value) {
        self.claude_progress_boundary(message);
        let pending = &mut self.turn.claude.progress;
        if block["type"] == "thinking" && !string(&message["id"]).is_empty() {
            let line = if pending.is_some() && has_progress_lines(string(&message["model"])) {
                block["thinking"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            } else {
                None
            };
            *pending = Some(Progress {
                message: string(&message["id"]).to_owned(),
                line,
            });
        } else if block["type"] != "tool_use" {
            *pending = None;
        }
    }

    fn claude_system(&mut self, frame: &Value) {
        let key = string(&frame["tool_use_id"]);
        match string(&frame["subtype"]) {
            "init" => {
                if let Some(sid) = frame["session_id"].as_str().filter(|sid| !sid.is_empty()) {
                    self.thread = Some(sid.to_owned());
                    self.confirmed = true;
                    self.emit("thread_confirmed", json!({"session_id":sid}));
                }
                self.turn.claude.follow_up = false;
            }
            "background_tasks_changed" => {
                self.turn.claude.tasks = list(&frame["tasks"])
                    .iter()
                    .filter(|task| task["ambient"] != true && task["awaited"] != true)
                    .map(|task| string(&task["task_id"]).to_owned())
                    .collect();
            }
            "task_started" if frame["is_backgrounded"] == true => {
                self.turn
                    .claude
                    .tasks
                    .insert(string(&frame["task_id"]).to_owned());
                self.background_tool(key);
            }
            "task_notification" => {
                if self.turn.claude.tasks.remove(string(&frame["task_id"])) {
                    self.turn.claude.follow_up = true;
                }
                self.end_tool(key, string(&frame["status"]), &frame["usage"]);
            }
            _ => {}
        }
    }

    fn claude_tool(&mut self, block: &Value, parent: Option<&str>, early: bool) {
        let introduction = if parent.is_none() {
            self.turn.claude.progress.take()
        } else {
            None
        };
        let key = string(&block["id"]);
        if key.is_empty() {
            return;
        }
        let name = string(&block["name"]);
        let first = self.turn.seen.insert(key.to_owned());
        let was_background = if first {
            // A streamed tool can be the last frame before a result. Do not
            // re-emit the preceding candidate when settling that result.
            if parent.is_none() {
                self.turn.reply.clear();
            }
            if let Some(Progress {
                message,
                line: Some(line),
            }) = introduction
            {
                self.emit(
                    "message",
                    json!({"item_id":format!("{message}:thinking"),"text":line,
                        "progress":true,"final":false}),
                );
            }
            false
        } else {
            // A repeat can only finish an open streamed call once. The seen
            // set outlives the call so a late frame cannot reopen it.
            let Some(call) = self.turn.claude.tools.get(key) else {
                return;
            };
            if early || !call.awaiting_input || call.fields["tool"] != name {
                return;
            }
            call.fields["background"] == true
        };
        let input = if early { &Value::Null } else { &block["input"] };
        let mut fields = json!({"tool":name,"parent_id":parent,"item_id":key,"status":"started"});
        let background = name == "Monitor" || input["run_in_background"] == true;
        if background || was_background {
            fields["background"] = json!(true);
        }
        if matches!(name, "Task" | "Agent") {
            fields["subagent"] = json!({"id":key,"parent_id":parent,"type":input["subagent_type"],
                "model":input["model"],"status":"started"});
        }
        self.turn.claude.tools.insert(
            key.to_owned(),
            Call {
                fields: fields.clone(),
                awaiting_input: early,
            },
        );
        if name == "Bash" {
            if let Value::Object(labels) = shell_fields(string(&input["command"])) {
                fields.as_object_mut().unwrap().extend(labels);
            }
        } else {
            fields["summary"] = if early || name.starts_with("mcp__") || name == "Skill" {
                json!("")
            } else {
                json!(tool_summary(input))
            };
            if name == "Skill" && skill_label(string(&input["skill"])) {
                fields["skill"] = input["skill"].clone();
            }
            if !first && fields["summary"] == "" && (!background || was_background) {
                return;
            }
        }
        self.emit("tool", fields);
    }

    fn background_tool(&mut self, key: &str) {
        if let Some(call) = self.turn.claude.tools.get_mut(key)
            && call.fields["background"] != true
        {
            call.fields["background"] = json!(true);
            let mut fields = call.fields.clone();
            fields.as_object_mut().unwrap().remove("subagent");
            fields["status"] = json!("backgrounded");
            self.emit("tool", fields);
        }
    }

    fn end_tool(&mut self, key: &str, status: &str, usage: &Value) {
        let Some(call) = self.turn.claude.tools.remove(key) else {
            return;
        };
        let mut tool = call.fields;
        tool["status"] = json!(status);
        if tool["subagent"].is_object() {
            let agent = &mut tool["subagent"];
            agent["status"] = json!(status);
            for (field, alt) in [
                ("tool_uses", "totalToolUseCount"),
                ("duration_ms", "totalDurationMs"),
            ] {
                if let Some(value) = usage
                    .get(field)
                    .or_else(|| usage.get(alt))
                    .filter(|x| x.is_number())
                {
                    agent[field] = value.clone();
                }
            }
        }
        self.emit("tool", tool);
    }

    fn claude_limits(&mut self, info: &Value) {
        if info["status"] == "rejected"
            && info["isUsingOverage"] != true
            && info["overageInUse"] != true
            && !string(&info["overageStatus"]).starts_with("allowed")
        {
            self.turn.claude.rejected = true;
        }
        for (window, minutes) in [("five_hour", 300), ("seven_day", 10080)] {
            let named = info["rateLimitType"] == window;
            let limits = &info["unifiedWindows"][window];
            if !named && !limits.is_object() {
                continue;
            }
            let own = if named { info } else { &Value::Null };
            let used = limits["utilization"]
                .as_f64()
                .or_else(|| own["utilization"].as_f64())
                .filter(|n| (0.0..=1.0).contains(n))
                .map(|n| (n * 10000.0).round() / 100.0);
            self.emit("rate_limits",json!({"status":own["status"],"window_minutes":minutes,
                "used_percent":used,"resets_at":iso(limits.get("resetsAt").unwrap_or(&own["resetsAt"]))}));
        }
    }

    fn claude_result(&mut self, result: &Value) {
        self.turn.claude.usage.bill(result, &mut self.claude_meter);
        if result["is_error"] == true || string(&result["subtype"]).starts_with("error") {
            let error = result["result"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| result["errors"][0].as_str())
                .unwrap_or("Claude turn failed");
            let mut fields = failure(error);
            if let Some(code) = result["api_error_status"].as_u64() {
                fields["code"] = json!(format!("api_error_{code}"));
                if matches!(code, 429 | 529) {
                    self.turn.claude.rejected = true;
                } else if code == 413 {
                    fields["class"] = json!("validation_error");
                    fields["code"] = json!("request_too_large");
                    fields["retryable"] = json!(false);
                    fields["limit"] = json!(false);
                }
            }
            self.turn.error = Some(fields);
        } else if self.turn.interrupt.is_none() {
            if !self.turn.claude.tasks.is_empty() || self.turn.claude.follow_up {
                return;
            }
            self.turn.error = None;
            if let Some(text) = result["result"].as_str().filter(|s| !s.is_empty()) {
                self.turn.reply = text.to_owned();
            }
        }
        self.claude_settle(Some(result));
    }

    pub(super) fn claude_exit(&mut self) {
        if self.turn.error.is_none() && self.turn.claude.rejected {
            self.turn.error = Some(failure("Claude usage limit reached"));
        }
        self.claude_settle(None);
    }

    fn claude_settle(&mut self, result: Option<&Value>) {
        if let Some(usage) = self.turn.claude.usage.event() {
            self.emit("tokens", usage);
        }
        if self.turn.interrupt.is_some() {
            self.finish(json!({"status":"interrupted"}));
        } else if let Some(mut error) = self.turn.error.take() {
            if self.turn.claude.rejected && error["retryable"] != false {
                error["class"] = json!("usage_limit");
                error["limit"] = json!(true);
                error["retryable"] = json!(true);
                if error["code"].is_null() {
                    error["code"] = json!("api_error_429");
                }
            }
            let message = string(&error["error"]).to_lowercase();
            error["auth_retry"] = json!(
                error["retryable"] != false
                    && (message.contains("refresh oauth")
                        || message.contains("lock_busy")
                        || message.contains("lock_timeout")
                        || message.contains("unexpected status 401"))
            );
            self.fail(error);
        } else if let Some(result) = result {
            self.answer();
            self.finish(json!({"status":"completed","stop_reason":result["stop_reason"]}));
        }
    }
}
