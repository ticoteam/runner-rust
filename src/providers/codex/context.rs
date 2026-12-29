//! Standing instructions and the release that receives them. A Codex which
//! keeps additional context through a compaction gets the instructions there.
//! Any other release reads them at the head of the prompt, as before.
use super::*;

/// Codex cuts a longer value without reporting it.
const VALUE_BYTES: usize = 4_000;

#[derive(Default)]
pub(super) struct Standing {
    text: String,
    // Belongs to one process. A replacement has to report its own release.
    kept: bool,
}

/// The release in a user agent such as `tico-keeper/0.172.0 (Linux)`.
fn release(agent: &Value) -> Option<&str> {
    let (_, rest) = agent.as_str()?.split_once('/')?;
    rest.split_whitespace().next()
}

/// Codex keeps these entries in a compacted history from 0.171.
fn keeps(version: &str) -> bool {
    let mut parts = version.split(['.', '-']).map(str::parse::<u64>);
    matches!((parts.next(), parts.next()),
        (Some(Ok(major)), Some(Ok(minor))) if (major, minor) >= (0, 171))
}

/// Where to end the first entry. Prefer a paragraph, then a line.
fn cut(text: &str) -> usize {
    if text.len() <= VALUE_BYTES {
        return text.len();
    }
    let end = (0..=VALUE_BYTES)
        .rev()
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or_default();
    ["\n\n", "\n"]
        .iter()
        .find_map(|mark| text[..end].rfind(mark).map(|at| at + mark.len()))
        .unwrap_or(end)
}

fn entries(mut text: &str) -> Value {
    let mut values = Vec::new();
    while !text.is_empty() {
        let (value, rest) = text.split_at(cut(text));
        values.push(value);
        text = rest;
    }
    // Codex reads entries in key order, so every number has the same width.
    let width = values.len().to_string().len().max(2);
    let mut map = serde_json::Map::new();
    for (i, value) in values.into_iter().enumerate() {
        map.insert(
            format!("tico_instructions_{:0width$}", i + 1),
            json!({"kind":"application","value":value}),
        );
    }
    Value::Object(map)
}

/// Why this release cannot run a turn, given the manifest's broken list. An
/// unreadable release is no evidence of a problem. An unreadable list is.
fn refusal(rules: &Value, agent: &Value) -> Option<String> {
    if rules.is_null() {
        return None;
    }
    // The manifest reader owns range syntax and the wording of a refusal.
    let codex = serde_json::from_value::<crate::manifest::Harness>(json!({
        "id":"codex","name":"Codex","host":"codex","executable":"codex",
        "providers":["openai"],"version":{"broken":rules}
    }));
    match codex {
        Ok(codex) => codex.problem(release(agent)?),
        Err(_) => Some("The list of broken Codex releases is invalid".into()),
    }
}

impl Standing {
    /// The rest of a prompt which opens with these instructions. A rest that
    /// is empty or reads as a command has to stay in the original text.
    fn rest<'a>(&self, prompt: &'a str) -> Option<&'a str> {
        if self.text.trim().is_empty() {
            return None;
        }
        prompt
            .strip_prefix(&self.text)?
            .strip_prefix("\n\n")
            .filter(|rest| {
                let rest = rest.trim_start();
                !rest.is_empty() && !rest.starts_with('/')
            })
    }

    pub(super) fn value(&self) -> Option<Value> {
        (self.kept && !self.text.is_empty()).then(|| entries(&self.text))
    }

    pub(super) fn forget(&mut self) {
        self.text.clear();
    }

    /// The same instructions for a process which has not reported a release.
    pub(super) fn reopened(&mut self) -> Self {
        Self {
            text: std::mem::take(&mut self.text),
            kept: false,
        }
    }
}

impl Adapter {
    /// Start an attempt's turn. The prompt is complete on its own. When it
    /// opens with the standing lines, joined by blank lines, a Codex that
    /// keeps them receives them as additional context instead. Later turns
    /// on this session repeat them until another attempt replaces them.
    pub fn begin_codex(&mut self, prompt: &str, standing: &[String]) -> Vec<Effect> {
        if self.runtime == Runtime::Codex && !self.active() {
            self.codex.standing.text = standing.join("\n\n");
            if self.codex.standing.rest(prompt).is_none() {
                self.codex.standing.forget();
            }
        }
        self.begin(prompt)
    }

    /// Why the running release was refused. No session was opened.
    pub fn codex_refusal(&self) -> Option<&str> {
        self.codex.refusal.as_deref()
    }

    /// Read the initialize reply. False means the process has to go.
    pub(super) fn codex_negotiate(&mut self, agent: &Value) -> bool {
        if let Some(text) = refusal(&self.settings["broken_versions"], agent) {
            // A version number is never evidence of a quota or login problem.
            self.fail(json!({"error":text,"limit":false,"class":"provider_error"}));
            self.codex.refusal = Some(text);
            self.out.extend([Effect::Close, Effect::Terminate]);
            return false;
        }
        self.codex.standing.kept = release(agent).is_some_and(keeps);
        true
    }

    /// Drop from the text what the next request carries as context.
    pub(super) fn codex_divide(&mut self) {
        if self.codex.standing.kept
            && let Some(rest) = self.codex.standing.rest(&self.turn.prompt)
        {
            self.turn.prompt = rest.to_owned();
        }
    }

    /// A prompt rendered for a replacement session. Its instructions can
    /// differ, and then the text has to carry all of them.
    pub(super) fn codex_replace(&mut self, prompt: String, params: &mut Value) {
        if self.codex.standing.rest(&prompt).is_none() {
            self.codex.standing.forget();
        }
        self.turn.prompt = prompt;
        self.codex_divide();
        params["input"] = json!([{"type":"text","text":self.turn.prompt}]);
        if self.codex.standing.value().is_none()
            && let Some(params) = params.as_object_mut()
        {
            params.remove("additionalContext");
        }
    }
}
