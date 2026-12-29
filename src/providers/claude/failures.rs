//! Only a bounded, scrubbed description survives a tool start. Keep the
//! diagnostic text separate from the labels attached to ordinary events.
use super::*;
use regex::Regex;
use std::sync::LazyLock;

fn tail(text: &str) -> String {
    let mut lines: Vec<_> = text.trim_end().lines().rev().take(40).collect();
    lines.reverse();
    let joined = lines.join("\n");
    if joined.len() <= 4096 {
        return joined;
    }
    let mut start = joined.len() - 4096;
    while !joined.is_char_boundary(start) {
        start += 1;
    }
    let suffix = &joined[start..];
    suffix.split_once('\n').map_or(suffix, |(_, s)| s).into()
}

impl Adapter {
    fn tool_text(&self, text: &str) -> String {
        // Use the same credential forms as synthetic ACP messages. Protect
        // short explicit fixture values too, before shortening any labels.
        static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\b(?:private|hidden|canary)(?:[-_.][\w.-]+)?\b").unwrap()
        });
        let markers = self.settings["env"]
            .as_object()
            .into_iter()
            .flat_map(|map| map.values())
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty());
        let clean = crate::redaction::mask_fixture(text.as_bytes(), markers, text.len());
        PRIVATE
            .replace_all(&self.acp_diagnostic(&clean), "[redacted]")
            .into_owned()
    }

    pub(super) fn tool_label(&self, text: &str) -> String {
        self.tool_text(text).chars().take(256).collect()
    }

    pub(super) fn tool_command(&self, name: &str, input: &Value) -> String {
        // Do not serialize arbitrary input, even transiently. In particular,
        // paths and commands supplied by an MCP server are opaque arguments.
        if name.starts_with("mcp__") || matches!(name, "Agent" | "Task" | "Skill") {
            return String::new();
        }
        let value = if matches!(name, "Bash" | "Monitor") {
            string(&input["command"])
        } else {
            ["file_path", "notebook_path", "path"]
                .into_iter()
                .map(|key| string(&input[key]))
                .find(|s| !s.trim().is_empty())
                .unwrap_or_default()
        };
        self.tool_text(value.trim())
    }

    pub(super) fn tool_failure(
        &self,
        fields: &Value,
        command: String,
        output: &Value,
        notice: bool,
    ) -> Value {
        let name = string(&fields["tool"]);
        let text = if let Some(s) = output.as_str() {
            s.to_owned()
        } else {
            list(output)
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let exit = if notice {
            None
        } else {
            text.lines()
                .next()
                .and_then(|s| s.strip_prefix("Exit code "))
                .and_then(|n| n.trim().parse::<i64>().ok())
        };
        json!({"item_id":fields["item_id"],"tool":name,"command":command,
            "exit_code":exit,"output_tail":tail(&self.tool_text(&text))})
    }
}
