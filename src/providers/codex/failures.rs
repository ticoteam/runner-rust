//! A failed call's description, kept apart from its public tool event.
//! Credentials are masked in whole values before anything is shortened.
use super::*;

const COMMAND_CHARS: usize = 1000;
const TAIL_LINES: usize = 40;
const TAIL_BYTES: usize = 4096;

fn ending(text: &str) -> &str {
    let text = text.trim_end();
    let first = text
        .rmatch_indices('\n')
        .nth(TAIL_LINES - 1)
        .map_or(0, |(at, _)| at + 1);
    let tail = &text[first..];
    if tail.len() <= TAIL_BYTES {
        return tail;
    }
    let mut cut = tail.len() - TAIL_BYTES;
    while !tail.is_char_boundary(cut) {
        cut += 1;
    }
    // Prefer to lose a partial line, unless it is the only one.
    let tail = &tail[cut..];
    tail.split_once('\n').map_or(tail, |(_, rest)| rest)
}

fn sensitive(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace(['_', '-', ' '], "");
    ["token", "password", "secret", "apikey", "authorization"]
        .iter()
        .any(|name| key.ends_with(name))
}

impl Adapter {
    // Mask each value before encoding. JSON escapes can otherwise split a
    // quoted credential into pieces that no longer resemble one.
    fn codex_arguments(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => json!(self.acp_diagnostic(text)),
            Value::Array(items) => items.iter().map(|v| self.codex_arguments(v)).collect(),
            Value::Object(map) => map
                .iter()
                .map(|(key, v)| {
                    let safe = if sensitive(key) && !v.is_null() {
                        json!("[redacted]")
                    } else {
                        self.codex_arguments(v)
                    };
                    (self.acp_diagnostic(key), safe)
                })
                .collect(),
            _ => value.clone(),
        }
    }

    fn codex_attempted(&self, item: &Value) -> String {
        if let Some(command) = item["command"].as_str() {
            return self.acp_diagnostic(command.trim());
        }
        match string(&item["type"]) {
            // The changed files identify an edit. Its diff is never kept.
            "fileChange" => {
                let paths: Vec<_> = list(&item["changes"])
                    .iter()
                    .filter_map(|change| change["path"].as_str())
                    .collect();
                return self.acp_diagnostic(&paths.join(" "));
            }
            "imageView" => return self.acp_diagnostic(string(&item["path"])),
            _ => (),
        }
        let input = ["arguments", "input"]
            .into_iter()
            .map(|key| &item[key])
            .find(|v| !v.is_null());
        match input {
            None => String::new(),
            Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
                Ok(v) if v.is_object() || v.is_array() => self.codex_arguments(&v).to_string(),
                _ => self.acp_diagnostic(text.trim()),
            },
            Some(v) => self.codex_arguments(v).to_string(),
        }
    }

    fn codex_printed(&self, value: &Value) -> String {
        match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Array(items) => items
                .iter()
                .map(|v| self.codex_printed(v))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            Value::Object(_) => {
                let text = ["message", "text", "content"]
                    .into_iter()
                    .map(|key| self.codex_printed(&value[key]))
                    .find(|text| !text.is_empty());
                if let Some(text) = text {
                    text
                } else if value["content"].is_array()
                    || string(&value["type"])
                        .to_ascii_lowercase()
                        .contains("image")
                {
                    // Encoded media explains nothing in a text diagnostic.
                    String::new()
                } else {
                    self.codex_arguments(value).to_string()
                }
            }
            _ => value.to_string(),
        }
    }

    pub(super) fn codex_failure(&self, item: &Value, tool: &str) -> Value {
        let command: String = self
            .codex_attempted(item)
            .chars()
            .take(COMMAND_CHARS)
            .collect();
        let output = [
            "aggregatedOutput",
            "error",
            "output",
            "result",
            "contentItems",
        ]
        .into_iter()
        .map(|key| self.codex_printed(&item[key]))
        .find(|text| !text.trim().is_empty())
        .unwrap_or_default();
        json!({"item_id":string(&item["id"]),"tool":tool,"command":command,
            "exit_code":item["exitCode"].as_i64(),
            "output_tail":ending(&self.acp_diagnostic(&output))})
    }
}
