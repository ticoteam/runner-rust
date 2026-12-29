//! Synthetic Codex MCP prompts. The form policy follows the public Tico
//! contract for a single invocation. No persisted authorization is created.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Form {
    #[serde(default)]
    properties: BTreeMap<String, Field>,
    required: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(rename = "const")]
    value: String,
    #[serde(rename = "title")]
    _label: Option<String>,
}

#[derive(Deserialize)]
struct Field {
    #[serde(rename = "type")]
    kind: Option<String>,
    title: Option<String>,
    description: Option<String>,
    #[serde(rename = "enumNames")]
    _labels: Option<Vec<String>>,
    #[serde(rename = "enum")]
    values: Option<Vec<String>>,
    #[serde(rename = "oneOf")]
    choices: Option<Vec<Choice>>,
    default: Option<Value>,
}

fn temporary(value: &str) -> bool {
    let text = value.trim().to_ascii_lowercase();
    let separator = |c: char| c == '_' || c == '-' || c.is_whitespace();
    for prefix in ["allow", "accept", "once", "approve"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let rest = rest.trim_start_matches(separator);
            return rest.is_empty() && text == prefix
                || rest
                    .strip_prefix("once")
                    .is_some_and(|s| s.is_empty() || s.trim_start_matches(separator) == "only")
                || rest
                    .strip_prefix("this")
                    .is_some_and(|s| s.trim_start_matches(separator) == "time");
        }
    }
    false
}

fn lasting(text: &str) -> bool {
    let label = text.to_ascii_lowercase();
    [
        "always",
        "session",
        "forever",
        "permanent",
        "persist",
        "remember",
    ]
    .into_iter()
    .any(|word| label.contains(word))
}

impl Field {
    fn answer(self, name: &str) -> Option<Value> {
        if self.kind.as_deref() == Some("boolean")
            && (lasting(name)
                || self.title.as_deref().is_some_and(lasting)
                || self.description.as_deref().is_some_and(lasting))
        {
            return Some(Value::Bool(false));
        }
        let choices = match self.choices {
            Some(rows) => rows.into_iter().map(|row| row.value).collect(),
            None => self.values.unwrap_or_default(),
        };
        if let Some(value) = choices.iter().find(|value| temporary(value)) {
            return Some(Value::String(value.clone()));
        }
        match self.default {
            Some(Value::String(ref value)) if lasting(value) && choices.contains(value) => None,
            other => other,
        }
    }
}

pub(super) fn reply(params: &Value) -> Value {
    match params["mode"].as_str() {
        Some("form") => (),
        Some("url") => return json!({"action":"cancel"}),
        _ => return json!({"action":"cancel","content":null}),
    }
    let schema = &params["requestedSchema"];
    if !schema.is_object() {
        return json!({"action":"accept"});
    }
    let Ok(form) = Form::deserialize(schema) else {
        return json!({"action":"accept"});
    };
    let answers: BTreeMap<_, _> = form
        .properties
        .into_iter()
        .filter_map(|(key, field)| field.answer(&key).map(|value| (key, value)))
        .collect();
    if form
        .required
        .into_iter()
        .flatten()
        .all(|key| answers.contains_key(&key))
    {
        json!({"action":"accept","content":answers})
    } else {
        json!({"action":"cancel"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_of_controls_the_choice_even_with_an_enum() {
        let request = json!({"mode":"form","requestedSchema":{
            "properties":{"choice":{
                "enum":["approve_once"],
                "oneOf":[{"const":"persistentlyAllow"},{"const":"deny"}],
                "default":"persistentlyAllow"
            }},
            "required":["choice"]
        }});
        assert_eq!(reply(&request), json!({"action":"cancel"}));
    }

    #[test]
    fn persistent_defaults_do_not_override_a_single_use_answer() {
        let request = json!({"mode":"form","requestedSchema":{
            "properties":{
                "forSession":{"type":"boolean","default":true},
                "scope":{"enum":["allowAlways","allowThisTime"],"default":"allowAlways"}
            },
            "required":["forSession","scope"]
        }});
        assert_eq!(
            reply(&request),
            json!({"action":"accept","content":{
                "forSession":false,"scope":"allowThisTime"
            }})
        );
    }
}
