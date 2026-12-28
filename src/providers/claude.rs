use super::*;
use std::time::Duration;
use tokio::time::Instant;

mod echo;
mod errors;
mod failures;
pub mod flags;
mod restore;
mod transcript;
mod wait;
mod windows;

pub(crate) use errors::ClaudeStderr;

#[derive(Default)]
pub(super) struct Stream {
    tools: HashMap<String, Call>,
    thought_at: Option<Instant>,
    progress: Option<Progress>,
    calls_by_task: HashMap<String, String>,
    background: Vec<wait::Task>,
    awaiting_summary: bool,
    summary_by: Option<Instant>,
    answered: Option<Answer>,
    sent: Vec<String>,
    unread: HashSet<String>,
    echo: echo::Echo,
    read_by: Option<Instant>,
    limit_by: Option<Instant>,
    last_message: Option<(String, String)>,
    limited: Option<Limit>,
    auth_failed: bool,
    usage: Usage,
    restore: restore::Restore,
    wait: wait::Wait,
}

/// A structured refusal proves the quota is spent. Claude's own notice also
/// ends the turn, but its words and any status still decide the failure class.
#[derive(Clone, Copy, PartialEq)]
enum Limit {
    Notice,
    Rejected,
}

struct Answer {
    text: Option<String>,
    stop_reason: Value,
}

const READ_WAIT: Duration = Duration::from_secs(120);
const LIMIT_WAIT: Duration = Duration::from_secs(20);

impl Stream {
    fn replay(&mut self, frame: &Value) -> bool {
        let uuid = string(&frame["uuid"]);
        let known = self.sent.iter().any(|key| key == uuid);
        if !known && frame["isReplay"] != true {
            return false;
        }
        if known {
            self.unread.remove(uuid);
        } else if let Some(key) = self.sent.iter().find(|key| self.unread.contains(*key)) {
            // Older CLIs can replay a different UUID or omit it entirely.
            self.unread.remove(key);
        }
        if self.unread.is_empty() {
            self.read_by = None;
        }
        true
    }
}

struct Call {
    fields: Value,
    awaiting_input: bool,
    command: String,
    omit_output: bool,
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

#[derive(Clone, Default)]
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

/// What lasts as long as one Claude process, across its turns.
#[derive(Default)]
pub(super) struct Meter {
    spend: Spend,
    /// The UUID of each main session message the process emitted.
    said: HashSet<String>,
}

impl Meter {
    fn zero() -> Self {
        Self {
            spend: Spend::zero(),
            ..Default::default()
        }
    }
}

// A connected child reports session totals across turns. Keep its last
// reading separate from the per-turn request list, even after a reset.
#[derive(Default)]
struct Spend {
    usd: Option<f64>,
    models: HashMap<String, [u64; 4]>,
}

impl Spend {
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

    fn bill(&mut self, result: &Value, spend: &mut Spend) {
        let u = &result["usage"];
        let reported = amounts(u);
        let used = total(reported);
        let previous = std::mem::replace(spend, Spend::read(result, "total_cost_usd"));
        let growth = spend.growth(&previous, used);
        if let Some((price, _)) = growth {
            self.cost = Some(self.cost.unwrap_or_default() + price);
        } else if spend.usd.is_some_and(|n| n > 0.0) {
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
        let features = self.claude_features();
        let model = self.setting("model", "default");
        if model != "default" && !model.to_ascii_lowercase().starts_with("gpt-") {
            args.extend(["--model".into(), model.into()]);
        }
        let effort = self.effort().to_ascii_lowercase();
        if matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max") && features.effort
        {
            args.extend(["--effort".into(), effort]);
        }
        if features.thinking_display {
            args.extend(["--thinking-display".into(), "summarized".into()]);
        }
        args.extend(["--settings".into(), self.claude_settings()]);
        // A named session needs no model request to give it a title.
        if let Some(title) = self.claude_title() {
            args.extend(["--name".into(), title]);
        }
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
                Some(id) => Meter {
                    spend: Spend::restore(&mut self.settings, &id).unwrap_or_default(),
                    ..Default::default()
                },
                None => Meter::zero(),
            };
        }
        self.emit("status", status);
        if self.connected {
            self.turn.claude.echo.expect();
        }
        self.claude_input(prompt, false);
        self.connected = true;
    }

    pub(super) fn claude_message(prompt: &str) -> Value {
        json!({"type":"user","uuid":id(),"message":{"role":"user","content":[{"type":"text","text":prompt}]}})
    }

    pub(super) fn claude_input(&mut self, prompt: &str, steer: bool) {
        // Writing nothing tells the driver to keep the message for later.
        if steer && !self.claude_features().steer {
            return;
        }
        let state = &mut self.turn.claude;
        if state.limit_by.is_some() || state.restore.deadline().is_some() || state.wait.ending() {
            return;
        }
        if steer {
            state.restore.sent(prompt);
        }
        let mut frame = Self::claude_message(prompt);
        if steer {
            let mut agents: Vec<_> = self
                .turn
                .claude
                .tools
                .iter()
                .filter(|(key, call)| {
                    call.fields["subagent"].is_object()
                        && call.fields["parent_id"].is_null()
                        && call.fields["background"] != true
                        && call.fields["item_id"] == key.as_str()
                })
                .map(|(key, _)| key.clone())
                .collect();
            agents.sort_unstable();
            for key in agents {
                self.write(json!({"type":"control_request","request_id":id(),
                    "request":{"subtype":"background_tasks","tool_use_id":key}}));
            }
            frame["priority"] = json!("next");
        }
        let uuid = string(&frame["uuid"]).to_owned();
        let state = &mut self.turn.claude;
        state.answered = None;
        state.summary_by = None;
        state.awaiting_summary = false;
        state.wait.reset();
        state.unread.insert(uuid.clone());
        state.sent.push(uuid);
        self.write(frame);
    }

    pub(super) fn claude_receive(&mut self, frame: &Value) {
        self.claude_said(frame);
        if self.turn.claude.wait.ending() && self.turn.interrupt.is_none() {
            // The answer is settled. Only a stop can still change the outcome.
            return;
        }
        self.claude_frame(frame);
        self.claude_track_wait(frame);
    }

    fn claude_frame(&mut self, frame: &Value) {
        let parent = frame["parent_tool_use_id"]
            .as_str()
            .filter(|s| !s.is_empty());
        let main = parent.is_none();
        if !self.claude_admits(frame, main) {
            return;
        }
        let state = &mut self.turn.claude;
        if state.read_by.is_some() {
            state.read_by = Some(Instant::now() + READ_WAIT);
        }
        if main
            && matches!(string(&frame["type"]), "assistant" | "stream_event")
            && state.summary_by.take().is_some()
        {
            // Model work has resumed. Never apply a prior result mid-reply.
            state.answered = None;
        }
        if main && frame["type"] == "user" && state.replay(frame) {
            return;
        }
        if !(main && frame["type"] == "result") && self.turn.claude.restore.output() {
            self.claude_settle(None);
            return;
        }
        if self.goal_event(frame) {
            return;
        }
        self.turn.claude.usage.record(frame);
        let msg = &frame["message"];
        match string(&frame["type"]) {
            "system" if main && frame["subtype"] == "compact_boundary" => self.compacted(),
            "system" => self.claude_system(frame, main),
            "stream_event" => {
                if main {
                    self.turn.claude.limit_by = None;
                }
                self.claude_stream(&frame["event"], parent);
            }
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
                    let error = string(&frame["error"]);
                    self.turn.claude.auth_failed |= error == "authentication_failed";
                    if error == "rate_limit" || frame["api_error"] == "usage_limit_reached" {
                        self.claude_limits(&frame["api_error_params"]["rate_limit_info"]);
                    }
                    let notice = matches!(error, "rate_limit" | "billing_error")
                        || frame["api_error"] == "usage_limit_reached"
                        || ((!error.is_empty() || msg["model"] == "<synthetic>")
                            && is_limit(&text));
                    self.turn.claude.limit_by = notice.then(|| Instant::now() + LIMIT_WAIT);
                    if notice {
                        self.turn.claude.limited.get_or_insert(Limit::Notice);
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
                        if notice || !error.is_empty() {
                            self.turn.error = Some(failure(text.trim()));
                        }
                    }
                }
            }
            "user" => {
                let result = &frame["tool_use_result"];
                let results = list(&msg["content"])
                    .iter()
                    .filter(|b| b["type"] == "tool_result");
                let result = if results.clone().count() == 1 {
                    result
                } else {
                    &Value::Null
                };
                let launched =
                    result["status"] == "async_launched" || result["backgroundTaskId"].is_string();
                for b in results {
                    let key = string(&b["tool_use_id"]);
                    let failed = b["is_error"] == true || result["interrupted"] == true;
                    if launched && !failed {
                        self.background_tool(key);
                    } else if self
                        .turn
                        .claude
                        .tools
                        .get(key)
                        .is_some_and(|call| call.fields["background"] != true)
                    {
                        let status = if failed { "failed" } else { "completed" };
                        self.end_tool(key, status, result, &b["content"], false);
                    }
                }
            }
            "rate_limit_event" if main => self.claude_limits(&frame["rate_limit_info"]),
            "result" if main => self.claude_result(frame),
            "control_response"
                if main
                    && self.turn.interrupt.is_some()
                    && frame["response"]["request_id"].as_str()
                        == self.turn.interrupt.as_deref() =>
            {
                self.claude_settle(None)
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

    fn claude_system(&mut self, frame: &Value, main: bool) {
        let key = string(&frame["tool_use_id"]);
        let task = string(&frame["task_id"]);
        match string(&frame["subtype"]) {
            "init" if main => {
                if self.turn.claude.awaiting_summary {
                    self.turn.claude.answered = None;
                    self.turn.claude.awaiting_summary = false;
                    self.turn.claude.summary_by = None;
                }
                // An init without a name is still about the session asked for.
                let named = frame["session_id"].as_str().filter(|sid| !sid.is_empty());
                if let Some(sid) = named.map(str::to_owned).or_else(|| self.thread.clone()) {
                    self.thread = Some(sid.clone());
                    self.confirmed = true;
                    self.emit("thread_confirmed", json!({"session_id":sid}));
                }
            }
            "background_tasks_changed" if main => {
                // Only this snapshot determines whether the session is busy.
                // A notification ends one call and can precede its removal.
                self.turn.claude.background = wait::Task::listed(&frame["tasks"]);
                self.claude_finish_ready();
            }
            "task_started" => {
                if !task.is_empty() && !key.is_empty() {
                    self.turn
                        .claude
                        .calls_by_task
                        .insert(task.into(), key.into());
                }
                if frame["is_backgrounded"] == true {
                    self.background_tool(key);
                }
            }
            "task_updated" if frame["patch"]["is_backgrounded"] == true => {
                if let Some(call) = self.turn.claude.calls_by_task.get(task).cloned() {
                    self.background_tool(&call);
                }
            }
            "task_notification" => {
                // A notified task can wake the model for one more result.
                // A plain empty snapshot, by itself, needs no such wait.
                let listed = self.turn.claude.background.iter().any(|t| t.id == task);
                if main && !task.is_empty() && listed {
                    self.turn.claude.awaiting_summary = true;
                }
                let call = self.turn.claude.calls_by_task.remove(task);
                let key = if key.is_empty() {
                    call.as_deref().unwrap_or_default()
                } else {
                    key
                };
                let status = match string(&frame["status"]) {
                    "completed" => "completed",
                    "error" | "failed" => "failed",
                    _ => "interrupted",
                };
                self.end_tool(key, status, &frame["usage"], &frame["summary"], true);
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
        let name = block["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("tool");
        let label = self.tool_label(name);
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
            if early || !call.awaiting_input || call.fields["tool"] != label {
                return;
            }
            call.fields["background"] == true
        };
        let input = if early { &Value::Null } else { &block["input"] };
        let parent = parent.map(|id| self.tool_label(id));
        let item = self.tool_label(key);
        let mut fields = json!({"tool":label,"parent_id":parent,"item_id":item,"status":"started"});
        let background = name == "Monitor" || input["run_in_background"] == true;
        if background || was_background {
            fields["background"] = json!(true);
        }
        if matches!(name, "Task" | "Agent") {
            let field = |key: &str| input[key].as_str().map(|s| self.tool_label(s));
            fields["subagent"] = json!({"id":item,"parent_id":parent,"type":field("subagent_type"),
                "model":field("model"),"status":"started"});
        }
        let command = self.tool_command(name, input);
        let call = Call {
            fields: fields.clone(),
            awaiting_input: early,
            command: command.chars().take(wait::COMMAND_CHARS).collect(),
            omit_output: name.starts_with("mcp__") || name == "Skill",
        };
        self.turn.claude.tools.insert(key.to_owned(), call);
        if name == "Bash" {
            if let Value::Object(labels) = shell_fields(string(&input["command"])) {
                fields.as_object_mut().unwrap().extend(labels);
            }
            // Shell risk labels describe the command even when a supplied
            // path takes precedence for display. Redact before shortening.
            fields["summary"] = match tools::tool_path(input) {
                Some(path) => json!(tools::clip(&self.tool_label(path))),
                None => json!(self.tool_label(string(&fields["summary"]))),
            };
        } else {
            fields["summary"] = if name == "Monitor" {
                shell_fields(&command)["summary"].clone()
            } else {
                json!(command.chars().take(120).collect::<String>())
            };
            if name == "Skill" {
                let skill = self.tool_label(string(&input["skill"]));
                if skill_label(&skill) {
                    fields["skill"] = json!(skill);
                }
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

    fn end_tool(&mut self, key: &str, status: &str, usage: &Value, output: &Value, notice: bool) {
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
        let output = if call.omit_output {
            &Value::Null
        } else {
            output
        };
        let detail =
            (status == "failed").then(|| self.tool_failure(&tool, call.command, output, notice));
        self.emit("tool", tool);
        if let Some(failed) = detail {
            self.emit("diagnostic", json!({"failed_tool":failed}));
        }
    }

    fn claude_limits(&mut self, info: &Value) {
        if windows::exhausted(info) {
            let state = &mut self.turn.claude;
            state.limited = Some(Limit::Rejected);
            state
                .limit_by
                .get_or_insert_with(|| Instant::now() + LIMIT_WAIT);
        }
        for row in windows::readings(info) {
            self.emit("rate_limits", row);
        }
    }

    fn claude_result(&mut self, result: &Value) {
        let state = &mut self.turn.claude;
        let first = &state.sent[0];
        // On resume Claude can report a previous task's exit before reading
        // the new prompt. Its zero-turn success belongs to neither this reply
        // nor this turn's meter. An early error is still authoritative.
        if self.turn.interrupt.is_none()
            && state.unread.contains(first)
            && result["subtype"] == "success"
            && result["is_error"] != true
            && result["num_turns"] == 0
            && string(&result["result"]).is_empty()
        {
            return;
        }
        state.unread.remove(first);
        state.usage.bill(result, &mut self.claude_meter.spend);
        if result["is_error"] == true || string(&result["subtype"]).starts_with("error") {
            let rejected = state.limited == Some(Limit::Rejected);
            self.turn.error = Some(errors::result_failure(result, rejected));
            if self.claude_missing(result) {
                return;
            }
        } else if self.turn.interrupt.is_none() {
            self.turn.error = None;
            state.restore.output();
            if !state.unread.is_empty() {
                state.read_by = Some(Instant::now() + READ_WAIT);
                return;
            }
            state.answered = Some(Answer {
                text: result["result"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
                stop_reason: result["stop_reason"].clone(),
            });
            self.claude_finish_ready();
            return;
        }
        self.claude_settle(None);
    }

    fn claude_finish_ready(&mut self) {
        let state = &mut self.turn.claude;
        // Either the first result or the last empty snapshot can arrive
        // first. Only start waiting for a possible second init once both
        // have arrived. Some CLI sessions stay silent after a notification.
        if !state.background.is_empty() || self.turn.interrupt.is_some() {
            state.summary_by = None;
            return;
        }
        if state.awaiting_summary && state.answered.is_some() {
            state
                .summary_by
                .get_or_insert_with(|| Instant::now() + Duration::from_millis(500));
            return;
        }
        if let Some(answer) = state.answered.take() {
            if let Some(text) = answer.text {
                self.turn.reply = text;
            }
            self.claude_settle(Some(answer.stop_reason));
        }
    }

    pub(crate) fn claude_deadline(&self) -> Option<Instant> {
        if self.runtime != Runtime::Claude || !self.active() || self.turn.interrupt.is_some() {
            return None;
        }
        let state = &self.turn.claude;
        if state.wait.ending() {
            return None;
        }
        [
            state.echo.deadline(),
            state.read_by,
            state.limit_by,
            state.summary_by,
            state.restore.deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn claude_summary_ready(&mut self) -> Option<Vec<Effect>> {
        let at = self.turn.claude.summary_by?;
        if self.claude_deadline()? != at || Instant::now() < at {
            return None;
        }
        self.turn.claude.summary_by = None;
        self.turn.claude.awaiting_summary = false;
        self.claude_finish_ready();
        Some(self.drain())
    }

    pub(crate) fn claude_timeout(&mut self) -> Vec<Effect> {
        let state = &self.turn.claude;
        let due = self.claude_deadline();
        if due.is_some() && due == state.echo.deadline() {
            self.turn.error = Some(failure(&format!(
                "Claude's kept process did not take the message within {} s; it was stopped",
                echo::ECHO_WAIT.as_secs()
            )));
        } else if due.is_some() && due == state.read_by {
            self.emit(
                "diagnostic",
                json!({"end_reason":"Timeout: follow-up read limit (120 seconds)"}),
            );
            self.turn.error = Some(failure(
                "Claude did not read a follow-up message within 120 s; it was not applied",
            ));
        }
        self.exit(-1, "")
    }

    pub(super) fn claude_exit(&mut self, code: i32, evidence: ClaudeStderr) {
        if self.turn.claude.wait.ending() {
            self.claude_wait_answer();
            return;
        }
        self.claude_missing_exit(code);
        if self.turn.error.is_none() && self.turn.claude.limited.is_some() {
            self.turn.error = Some(failure("Claude usage limit reached"));
        } else if self.turn.error.is_none()
            && self
                .turn
                .claude
                .sent
                .iter()
                .skip(1)
                .any(|key| self.turn.claude.unread.contains(key))
        {
            self.turn.error = Some(failure(
                "Claude exited before reading a follow-up message; it was not applied",
            ));
        }
        if self.turn.error.is_none() {
            self.turn.error = Some(evidence.failure(code));
        } else if self.turn.claude.limited == Some(Limit::Rejected)
            && let Some(error) = &self.turn.error
        {
            // No result means no status, so the refusal itself decides.
            let result = json!({"result":error["error"]});
            self.turn.error = Some(errors::result_failure(&result, true));
        }
        self.claude_settle(None);
    }

    fn claude_settle(&mut self, stop_reason: Option<Value>) {
        if let Some(usage) = self.turn.claude.usage.event() {
            self.emit("tokens", usage);
        }
        if self.turn.interrupt.is_some() {
            self.finish(json!({"status":"interrupted"}));
        } else if let Some(mut error) = self.turn.error.take() {
            if self.turn.claude.limited.is_some() && error["retryable"] != false {
                error["limit"] = json!(true);
            }
            let installed = string(&self.settings["synthetic_integrations"]["claude_version"]);
            errors::annotate(&mut error, installed, self.turn.claude.auth_failed);
            self.fail(error);
        } else if let Some(stop) = stop_reason {
            self.answer();
            self.finish(json!({"status":"completed","stop_reason":stop}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, sleep_until};

    fn row<'a>(effects: &'a [Effect], kind: &str) -> &'a Value {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Event(event) if event["kind"] == kind => Some(event),
                _ => None,
            })
            .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn unread_timeout_starts_at_result_and_extends_on_output() {
        let mut a = Adapter::new("claude", json!({})).unwrap();
        a.begin("first");
        a.steer("follow-up");
        assert_eq!(a.claude_deadline(), None);
        a.receive(json!({"type":"result","result":"first"}));
        let start = Instant::now();
        assert_eq!(a.claude_deadline(), Some(start + Duration::from_secs(120)));
        advance(Duration::from_secs(119)).await;
        a.receive(json!({"type":"system","subtype":"status"}));
        sleep_until(a.claude_deadline().unwrap()).await;
        assert_eq!(start.elapsed(), Duration::from_secs(239));
        let effects = a.claude_timeout();
        assert!(row(&effects, "diagnostic")["end_reason"].is_string());
        assert_eq!(row(&effects, "turn_failed")["limit"], false);
        assert_eq!(a.claude_deadline(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn notification_before_the_first_result_can_end_quietly_or_start_a_summary() {
        for follow in [false, true] {
            let mut a = Adapter::new("claude", json!({})).unwrap();
            a.begin("question");
            a.receive(json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"one"}]}));
            a.receive(json!({"type":"system","subtype":"task_notification","task_id":"one","status":"completed"}));
            a.receive(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
            assert!(a.claude_deadline().is_none());
            a.receive(json!({"type":"assistant","message":{"content":[]}}));
            a.receive(json!({"type":"result","result":"first"}));
            assert!(a.active());
            let at = a.claude_deadline().unwrap();
            assert_eq!(at, Instant::now() + Duration::from_millis(500));
            let events = if follow {
                a.receive(json!({"type":"system","subtype":"init","session_id":"continued"}));
                sleep_until(at).await;
                assert!(a.claude_summary_ready().is_none());
                assert!(a.active());
                a.receive(json!({"type":"result","result":"second"}))
            } else {
                sleep_until(at).await;
                a.claude_summary_ready().unwrap()
            };
            assert_eq!(row(&events, "turn_completed")["kind"], "turn_completed");
            assert!(!a.active());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn rejection_is_bounded_and_an_interrupt_cancels_the_deadline() {
        for stop in [true, false] {
            let mut a = Adapter::new("claude", json!({})).unwrap();
            a.begin("question");
            a.receive(json!({"type":"rate_limit_event","rate_limit_info":{
                "status":"rejected","overageStatus":"allowed_warning"}}));
            assert_eq!(a.claude_deadline(), None);
            let start = Instant::now();
            let event = json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}});
            a.receive(event.clone());
            assert!(a.steer("blocked").is_empty());
            advance(Duration::from_secs(15)).await;
            a.receive(event);
            if stop {
                a.interrupt();
                assert_eq!(a.claude_deadline(), None);
            } else {
                sleep_until(a.claude_deadline().unwrap()).await;
                assert_eq!(start.elapsed(), Duration::from_secs(20));
                assert_eq!(row(&a.claude_timeout(), "turn_failed")["limit"], true);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stale_output_cannot_extend_a_warm_prompt_deadline() {
        let mut a = Adapter::new("claude", json!({})).unwrap();
        a.begin("first");
        a.receive(json!({"type":"result","result":"done"}));
        let start = Instant::now();
        a.begin("second");
        advance(Duration::from_secs(100)).await;
        assert!(
            a.receive(json!({"type":"result","result":"old"}))
                .is_empty()
        );
        sleep_until(a.claude_deadline().unwrap()).await;
        assert_eq!(start.elapsed(), Duration::from_secs(120));
        let effects = a.claude_timeout();
        assert_eq!(row(&effects, "turn_failed")["limit"], false);
        assert!(!a.active());
    }
}
