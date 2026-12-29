//! Render only the fields that are part of a synthetic read. Never return
//! the source fixture, including its image, download payloads or hidden nodes.
use super::{Node, Page, site};
use reqwest::Url;
use serde_json::{Value, json};
use std::fmt::Write;

const LIMIT: usize = 30_000;
const TRUNCATED: &str = "\n… (the page goes on: scroll, or read again after acting)";

impl Page {
    pub(super) fn outline(&self, generation: u64, refs: &mut Vec<usize>) -> Value {
        let title = self.fixture.title.trim();
        let heading = if title.is_empty() {
            "(no title)"
        } else {
            title
        };
        let mut text = format!("{heading} — {}", self.url);
        let room = LIMIT - TRUNCATED.len();
        let mut elements = vec![];
        let visible: Vec<_> = self
            .fixture
            .elements
            .iter()
            .enumerate()
            .filter(|(_, node)| !node.hidden && !node.role.is_empty())
            .collect();
        if visible.is_empty() {
            text.push_str("\n(the page shows nothing yet)");
        }
        for (position, &(index, node)) in visible.iter().enumerate() {
            let slot = refs.len() + 1;
            let line = match node.role.as_str() {
                "heading" => format!(
                    "{} {}",
                    "#".repeat(node.level.unwrap_or(2).clamp(1, 6)),
                    node.label
                ),
                "frame" => format!("[frame] {}", node.label),
                "text" => {
                    let previous = position.checked_sub(1).map(|p| visible[p].1);
                    let next = visible.get(position + 1).map(|(_, n)| *n);
                    if node.label.is_empty()
                        || previous.is_some_and(|n| {
                            n.label == node.label && (n.actionable() || n.role == "text")
                        })
                        || next.is_some_and(|n| n.actionable() && n.label == node.label)
                    {
                        continue;
                    }
                    node.label.clone()
                }
                _ => node.describe(slot, &self.url),
            };
            if text.len() + 1 + line.len() > room {
                if text.len() <= room {
                    text.push_str(TRUNCATED);
                }
                break;
            }
            text.push('\n');
            text.push_str(&line);
            if node.actionable() {
                refs.push(index);
                let mut item = json!({
                    "ref":format!("e{generation}-{slot}"),
                    "role":node.role, "label":node.label,
                    "disabled":node.disabled,
                });
                if !node.protected() {
                    item["value"] = json!(node.value);
                }
                if matches!(node.role.as_str(), "checkbox" | "radio") {
                    item["checked"] = json!(node.checked);
                }
                elements.push(item);
            }
        }
        if text.len() > LIMIT {
            let mut end = room;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str(TRUNCATED);
        }
        json!({"ok":true,"title":title,"url":self.url.as_str(),"text":text,"elements":elements})
    }
}

impl Node {
    fn describe(&self, slot: usize, base: &Url) -> String {
        let mut line = format!("[e{slot}] {}", self.role);
        if !self.label.is_empty() {
            let _ = write!(line, " {:?}", self.label);
        }
        if self.role == "link"
            && let Some(url) = self
                .href
                .as_ref()
                .and_then(|href| base.join(href).ok())
                .and_then(|target| site(target).ok())
        {
            let _ = write!(line, " -> {url}");
        }
        let mut flags = Vec::new();
        if !self.kind.is_empty() {
            flags.push(self.kind.as_str());
        }
        if self.required {
            flags.push("required");
        }
        if matches!(self.role.as_str(), "checkbox" | "radio") {
            flags.push(if self.checked { "checked" } else { "unchecked" });
        }
        if self.disabled {
            flags.push("disabled");
        }
        if !flags.is_empty() {
            let _ = write!(line, " ({})", flags.join(", "));
        }
        if self.protected() {
            return line;
        }
        if !self.placeholder.is_empty() {
            let _ = write!(line, " placeholder {:?}", self.placeholder);
        }
        if let Some(value) = &self.value {
            let _ = write!(line, " = {value:?}");
        }
        if !self.options.is_empty() {
            let choices = self
                .options
                .iter()
                .take(20)
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = write!(line, " options: {choices}");
            if self.options.len() > 20 {
                let _ = write!(line, " (+{} more)", self.options.len() - 20);
            }
        }
        line
    }
}
