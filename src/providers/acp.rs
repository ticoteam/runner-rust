use super::*;
use chrono::{DateTime, Utc};
use regex::Regex;
use std::sync::LazyLock;

mod diagnostics;
mod outcome;
mod steps;
mod watch;

enum Answer {
    Stop(String),
    Failed(Value),
    Broken,
}

// Only a resume without a model selector needs explicit confirmation.
// A model reply may change the available levels. A level reply is final.
#[derive(Default, PartialEq)]
enum Selection {
    #[default]
    Opening,
    Discover,
    Model,
    Effort,
    Rejected,
}

#[derive(Default)]
pub(super) struct Stream {
    pub(super) junk: String,
    skipped: usize,
    capabilities: Value,
    options: Value,
    selection: Selection,
    recover_options: bool,
    bare_change: bool,
    saved: Option<String>,
    message: Option<String>,
    paragraph: bool,
    // Text someone can read has streamed. Blank chunks alone do not count.
    streamed: bool,
    questions: Vec<String>,
    notice: Option<String>,
    spent: [u64; 3],
    // Usage of the prompt before a continuation, until it is reported.
    owed: [u64; 3],
    continued: bool,
    last: Option<Answer>,
    log: Option<steps::Log>,
    broken: bool,
    watch: watch::Watch,
}

impl Stream {
    // Keep the last lines. An exiting CLI prints its reason at the end.
    fn note(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if !self.junk.is_empty() {
            self.junk.push('\n');
        }
        self.junk.extend(text.chars().take(1024));
        let extra = self.junk.lines().count().saturating_sub(5);
        if let Some(last) = extra.checked_sub(1)
            && let Some((end, _)) = self.junk.match_indices('\n').nth(last)
        {
            self.junk.drain(..=end);
        }
    }
}

fn values(option: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    for item in list(&option["options"]) {
        if let Some(group) = item["options"].as_array() {
            out.extend(group.iter().filter_map(|v| v["value"].as_str()));
        } else if let Some(v) = item["value"].as_str() {
            out.push(v);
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

fn selection(settings: &Value) -> (&str, &str) {
    let effort = ["reasoning_effort", "effort"]
        .into_iter()
        .map(|field| string(&settings[field]).trim())
        .find(|s| !s.is_empty())
        .unwrap_or("high");
    let requested = settings["model"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("gemini-4-neon");
    let model = requested
        .rsplit_once('-')
        .filter(|(_, level)| {
            *level == effort
                || matches!(
                    *level,
                    "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
        })
        .map_or(requested, |(base, _)| base);
    (model, effort)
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
            error["resets_at"] = json!(outcome::stamp(t));
        }
    }
    error
}

impl Adapter {
    pub(crate) fn acp_compatible(&self, settings: &Value) -> bool {
        self.runtime != Runtime::Antigravity
            || (self.thread_id() == settings["thread_id"].as_str()
                && selection(&self.settings) == selection(settings))
    }

    pub(super) fn acp_diagnostic(&self, text: &str) -> String {
        diagnostics::safe(text, &self.settings["env"])
    }

    // The new id is provisional through setup and prompt submission. Only
    // an update showing work, or a successful result, commits the switch.
    pub(super) fn acp_settle(&mut self) {
        // A continuation can fail or stop without a result of its own. The
        // first prompt's usage still belongs to the turn.
        let owed = std::mem::take(&mut self.turn.acp.owed);
        if owed != [0; 3] {
            self.turn.acp.spent = owed;
            self.acp_emit_spend();
        }
        if !self.confirmed && self.turn.acp.saved.is_some() {
            self.connected = false;
            self.thread = self.turn.acp.saved.take();
            self.confirmed = self.thread.is_some();
        }
    }

    /// A managed replacement needs the complete history. Rebuild only
    /// the prompt held by admission, before a single prompt is written.
    pub(crate) fn acp_replacement_prompt(
        &mut self,
        effects: &mut [Effect],
        full: impl FnOnce() -> String,
    ) {
        if self.turn.acp.saved.is_none() || !self.active() {
            return;
        }
        for effect in effects {
            if let Effect::Write(frame) = effect
                && frame["method"] == "session/prompt"
                && frame["id"] == self.next
            {
                self.turn.prompt = full();
                frame["params"]["prompt"][0]["text"] = json!(self.turn.prompt);
                break;
            }
        }
    }

    pub(crate) fn acp_prefix(&mut self, text: String) -> Vec<Effect> {
        self.turn.reply.clone_from(&text);
        self.turn.acp.streamed = true;
        self.turn.acp.paragraph = true;
        self.emit("delta", json!({"delta_kind":"text","text":text}));
        self.drain()
    }

    pub(super) fn acp_begin(&mut self) {
        // The last turn opened this session, but the prompt was refused
        // before any work. Nothing proves it can be continued.
        if !self.confirmed && self.thread.is_some() {
            self.thread = None;
            self.connected = false;
        }
        self.emit("status", json!({"state":"active"}));
        if self.thread.is_none() && self.settings["require_existing_session"] == true {
            self.reject_selection(failure(
                "No conversation found for this Antigravity thread on this computer",
            ));
            return;
        }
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
        if self.turn.acp.log.is_none() {
            match steps::Log::fixture(string(&self.settings["synthetic_case"])) {
                Ok(log) => self.turn.acp.log = log,
                Err(_) => {
                    self.fail(failure("Antigravity fixture log unavailable"));
                    return;
                }
            }
        }
        self.turn.acp.last = None;
        self.request(
            "session/prompt",
            json!({"sessionId":self.thread,"prompt":[{"type":"text","text":text}]}),
        );
        self.turn.acp.watch.start(self.next);
    }

    fn acp_replace(&mut self) {
        if self.settings["require_existing_session"] == true {
            self.reject_selection(failure(
                "No conversation found: Antigravity could not resume the saved conversation, so this turn was not sent",
            ));
            return;
        }
        self.turn.acp.saved = self.thread.take();
        self.confirmed = false;
        self.acp_open();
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
        } else {
            self.acp_replace();
            return;
        };
        if self.thread.is_some() {
            params["sessionId"] = json!(self.thread);
        }
        self.request(method, params);
    }

    pub(crate) fn acp_selection_failed(&self) -> bool {
        self.turn.acp.selection == Selection::Rejected
    }

    fn reject_selection(&mut self, details: Value) {
        self.turn.acp.selection = Selection::Rejected;
        self.fail(details);
    }

    fn acp_set(&mut self, next: Selection, key: &str, value: &str) {
        self.turn.acp.selection = next;
        self.request(
            "session/set_config_option",
            json!({"sessionId":self.thread,"configId":key,"value":value}),
        );
    }

    fn acp_configure(&mut self, response: &Value, resumed: bool) {
        const UNCONFIRMED: &str = concat!(
            "Antigravity resumed without a model list and did not confirm the requested ",
            "model and effort. The next turn will reopen this conversation."
        );
        let (model, effort) = selection(&self.settings);
        let (model, effort) = (model.to_owned(), effort.to_owned());
        let legacy = format!("{model}-{effort}");
        let state = &mut self.turn.acp;
        let prior = std::mem::take(&mut state.options);
        let menu = if response["configOptions"].is_array() {
            &response["configOptions"]
        } else {
            state.bare_change |= state.selection != Selection::Opening;
            &prior
        };
        let mut selectors = list(menu).iter().filter(|o| o["type"] == "select");
        let model_menu = selectors.clone().find(|o| o["id"] == "model");
        let thinking = selectors.find(|o| o["category"] == "thought_level");
        if resumed && model_menu.is_none() {
            state.recover_options = true;
            self.acp_set(Selection::Discover, "model", &model);
            return;
        }
        if state.selection == Selection::Discover && model_menu.is_none() {
            self.reject_selection(failure(UNCONFIRMED));
            return;
        }
        if matches!(state.selection, Selection::Opening | Selection::Discover)
            && let Some(option) = model_menu
        {
            let offered = values(option);
            let target = if offered.contains(&model.as_str()) {
                &model
            } else if offered.contains(&legacy.as_str()) {
                &legacy
            } else {
                self.reject_selection(failure("Antigravity model unavailable for this session"));
                return;
            };
            if option["currentValue"] != target.as_str() {
                // A bare acknowledgement can still use a previously listed
                // thinking selector. It can never prove recovery.
                state.options = menu.clone();
                self.acp_set(Selection::Model, "model", target);
                return;
            }
        }
        if state.selection != Selection::Effort
            && let Some(option) = thinking
            && option["currentValue"] != effort
            && values(option).contains(&effort.as_str())
        {
            self.acp_set(Selection::Effort, string(&option["id"]), &effort);
            return;
        }
        if state.recover_options {
            let selected = model_menu.and_then(|o| o["currentValue"].as_str());
            let level = thinking.and_then(|o| o["currentValue"].as_str());
            let confirmed = selected == Some(legacy.as_str())
                || (selected == Some(model.as_str()) && level == Some(effort.as_str()));
            if state.bare_change || !confirmed {
                self.reject_selection(failure(UNCONFIRMED));
                return;
            }
        }
        self.connected = true;
        let prompt = if self.turn.acp.saved.is_some() {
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
                self.turn.acp.watch.heard();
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
        let error = frame.get("error").filter(|e| !e.is_null());
        if self.turn.interrupt.is_some() {
            // A prompt that ended with a result ran in this session, even
            // when it was cancelled before any output.
            if method == "session/prompt" && error.is_none() && r.is_object() {
                self.confirmed = true;
            }
            self.finish(json!({"status":"interrupted"}));
            return;
        }
        if method == "session/prompt" {
            self.acp_result(key, r, error);
            return;
        }
        if let Some(error) = error {
            let mut details = self.acp_failure(error);
            if method == "session/set_config_option" {
                let reason = string(&details["error"]);
                details["error"] = json!(format!("Antigravity {method} failed: {reason}"));
                self.reject_selection(details);
            } else if matches!(method, "session/load" | "session/resume") {
                if details["class"] == "provider_error" {
                    self.acp_replace();
                } else {
                    self.reject_selection(details);
                }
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
                if method != "session/new"
                    && (!r.is_object()
                        || r.get("sessionId")
                            .is_some_and(|id| id.as_str() != self.thread_id()))
                {
                    self.acp_replace();
                    return;
                }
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
        let asked = if asked.is_empty() {
            "Choose an option."
        } else {
            asked
        };
        let question: String = self.acp_diagnostic(asked).chars().take(500).collect();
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
        if update["sessionUpdate"] == "fixture_children" {
            if self.settings["synthetic_case"] == "acp-children"
                && let Some(root) = self.thread.as_deref()
            {
                self.turn.acp.watch.children(root, update);
            }
            return;
        }
        self.turn.acp.watch.observe(update);
        if self.settings["synthetic_case"] == "acp-silent"
            && update["sessionUpdate"] == "agent_message_chunk"
        {
            self.turn.acp.watch.accelerate_fixture();
        }
        if self.turn.acp.watch.reply_finished() {
            self.acp_finish_hold(false);
            return;
        }
        let text = string(&update["content"]["text"]);
        match string(&update["sessionUpdate"]) {
            "fixture_step" => {
                if let Some(log) = &mut self.turn.acp.log
                    && log.append(update).is_err()
                {
                    self.fail(failure("Antigravity fixture step unavailable"));
                } else if self.settings["synthetic_case"] == "acp-broken-silent" {
                    self.turn.acp.watch.accelerate_fixture();
                }
                return;
            }
            // A chunk without text still shows that the model worked.
            "agent_message_chunk" | "agent_thought_chunk" if text.is_empty() => {}
            "agent_message_chunk" => {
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
                    let paragraph = std::mem::take(&mut s.paragraph) && s.streamed;
                    let piece = if paragraph {
                        // Earlier text can remain after a question. Its
                        // trailing space must not widen the break.
                        self.turn.reply.truncate(self.turn.reply.trim_end().len());
                        format!("\n\n{}", chunk.trim_start())
                    } else {
                        chunk.to_owned()
                    };
                    s.streamed |= !chunk.trim().is_empty();
                    self.turn.reply.push_str(&piece);
                    self.emit("delta", json!({"delta_kind":"text","text":piece}));
                }
            }
            "agent_thought_chunk" => {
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

    fn acp_result(&mut self, id: u64, result: &Value, error: Option<&Value>) {
        // During a prompt only another session/prompt can allocate an id.
        // A reply consumes its pending id once, even if the wire repeats it.
        if error.is_none() && result.is_object() {
            let usage = &result["usage"];
            let keys = ["inputTokens", "cachedReadTokens", "outputTokens"];
            for (total, key) in self.turn.acp.spent.iter_mut().zip(keys) {
                let count = compact_window(&usage[key]).unwrap_or_default() as u64;
                *total = total.saturating_add(count);
            }
        }
        if id == self.next {
            self.turn.acp.last = Some(match error {
                Some(e) => {
                    let failure = self.acp_failure(e);
                    if failure["class"] == "provider_error" && steps::rejected(e) {
                        Answer::Broken
                    } else {
                        Answer::Failed(failure)
                    }
                }
                None if result.is_object() => {
                    Answer::Stop(string(&result["stopReason"]).to_owned())
                }
                None => Answer::Failed(failure("Antigravity answered without a result")),
            });
        }
        if self.pending.values().any(|v| *v == "session/prompt") {
            return;
        }
        let stop = match self.turn.acp.last.take() {
            Some(Answer::Stop(stop)) => stop,
            Some(Answer::Broken) => return self.acp_forget(),
            Some(Answer::Failed(details)) => return self.fail(details),
            None => return self.fail(failure("Antigravity answered without a result")),
        };
        if matches!(stop.as_str(), "" | "end_turn") && self.turn.acp.watch.begin_hold() {
            return;
        }
        self.acp_complete(&stop);
    }

    pub(crate) fn acp_emit_spend(&mut self) {
        self.turn.acp.owed = [0; 3];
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
    }

    fn acp_complete(&mut self, stop: &str) {
        let cut = match stop {
            "max_tokens" => Some("the answer reached the model's output token limit"),
            "max_turn_requests" => Some("the turn reached its limit of model requests"),
            "error" => Some("error"),
            _ => None,
        };
        // A stop someone asked for is never turned into a failure. A
        // cancellation agy reports on its own can still have a cause.
        let asked = self.turn.interrupt.is_some();
        let step = if cut.is_some() || asked {
            None
        } else {
            self.acp_step()
        };
        if !matches!(stop, "cancelled" | "refusal")
            && step.as_ref().is_some_and(outcome::lost_answer)
            && self.acp_continue()
        {
            return;
        }
        self.acp_emit_spend();
        if let Some(reason) = cut {
            self.fail(failure(&format!("Antigravity stopped: {reason}")));
        } else if let Some(step) = step {
            self.acp_step_failed(&step, stop == "refusal");
        } else if !asked && self.turn.acp.notice.is_some() || stop == "refusal" {
            self.acp_quota_failure();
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

    fn acp_quota_failure(&mut self) {
        let reset = self.turn.acp.notice.as_deref().and_then(reset_time);
        self.fail(outcome::quota(reset));
    }
}
