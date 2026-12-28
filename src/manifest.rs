//! Parse employee manifests without executing tags, and read harness capability data.
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use yaml_rust2::{
    parser::{Event, Parser},
    scanner::TScalarStyle,
};

fn scalar(s: String, plain: bool, tag: &str) -> Value {
    if !plain && tag.is_empty() || tag == "str" {
        return Value::String(s);
    }
    match s.as_str() {
        "" | "null" | "Null" | "NULL" | "~" => return Value::Null,
        "true" | "True" | "TRUE" | "yes" | "Yes" | "YES" | "on" | "On" | "ON" => {
            return json!(true);
        }
        "false" | "False" | "FALSE" | "no" | "No" | "NO" | "off" | "Off" | "OFF" => {
            return json!(false);
        }
        _ => {}
    }
    let raw = s.replace('_', "");
    let abs = raw.trim_start_matches(['-', '+']);
    let sign = if raw.starts_with('-') { -1 } else { 1 };
    if abs.len() + 1 >= raw.len() && abs.starts_with(|c: char| c.is_ascii_digit()) {
        let value = if let Some(hex) = abs.strip_prefix("0x") {
            i64::from_str_radix(hex, 16).ok()
        } else if let Some(binary) = abs.strip_prefix("0b") {
            i64::from_str_radix(binary, 2).ok()
        } else if abs.starts_with('0') {
            i64::from_str_radix(abs, 8).ok()
        } else if abs.contains(':') {
            let mut terms = abs.split(':');
            terms
                .next()
                .and_then(|head| head.parse::<i64>().ok())
                .and_then(|n| {
                    terms.try_fold(n, |n, part| {
                        let digit = part.parse::<u8>().ok()?;
                        if digit >= 60 || part.len() > 2 {
                            return None;
                        }
                        n.checked_mul(60)?.checked_add(i64::from(digit))
                    })
                })
        } else {
            abs.parse().ok()
        };
        if let Some(n) = value {
            return json!(sign * n);
        }
    }
    if (raw.contains('.') || tag == "float")
        && let Ok(float) = raw.parse::<f64>()
        && float.is_finite()
    {
        return json!(float);
    }
    Value::String(s)
}

struct Document<'a> {
    parser: Parser<std::str::Chars<'a>>,
    anchors: HashMap<usize, Value>,
    budget: usize,
}
impl Document<'_> {
    fn next(&mut self) -> Result<Event> {
        Ok(self.parser.next_token()?.0)
    }
    fn read(&mut self, event: Event, depth: u8) -> Result<Value> {
        ensure!(depth < 64, "manifest is too deeply nested");
        let (anchor, value) = match event {
            Event::Alias(id) => {
                let value = self
                    .anchors
                    .get(&id)
                    .ok_or_else(|| anyhow::anyhow!("unresolved anchor"))?;
                self.budget = self
                    .budget
                    .checked_sub(value.to_string().len())
                    .ok_or_else(|| anyhow::anyhow!("expanded manifest too large"))?;
                return Ok(value.clone());
            }
            Event::Scalar(text, style, id, tag) => (
                id,
                scalar(
                    text,
                    style == TScalarStyle::Plain,
                    tag.as_ref().map_or("", |t| t.suffix.as_str()),
                ),
            ),
            Event::SequenceStart(id, _) => {
                let mut items = vec![];
                loop {
                    let e = self.next()?;
                    if e == Event::SequenceEnd {
                        break;
                    }
                    items.push(self.read(e, depth + 1)?);
                }
                (id, Value::Array(items))
            }
            Event::MappingStart(id, _) => {
                let mut result = serde_json::Map::new();
                loop {
                    let e = self.next()?;
                    if e == Event::MappingEnd {
                        break;
                    }
                    let merge =
                        matches!(&e,Event::Scalar(key,TScalarStyle::Plain,_,None) if key=="<<");
                    let key = match self.read(e, depth + 1)? {
                        Value::String(s) => s,
                        Value::Bool(v) => {
                            if v {
                                "True".into()
                            } else {
                                "False".into()
                            }
                        }
                        Value::Number(n) => n.to_string(),
                        Value::Null => "None".into(),
                        _ => bail!("non-scalar key"),
                    };
                    let e = self.next()?;
                    let v = self.read(e, depth + 1)?;
                    if merge {
                        let maps = if let Value::Array(items) = v {
                            items
                        } else {
                            vec![v]
                        };
                        for map in maps {
                            let Value::Object(fields) = map else {
                                bail!("invalid YAML merge")
                            };
                            for (k, v) in fields {
                                result.entry(k).or_insert(v);
                            }
                        }
                    } else {
                        result.insert(key, v);
                    }
                }
                (id, Value::Object(result))
            }
            _ => bail!("unexpected document boundary"),
        };
        if anchor != 0 {
            self.anchors.insert(anchor, value.clone());
        }
        Ok(value)
    }
}
pub fn parse(input: &str) -> Result<Value> {
    ensure!(input.len() <= 1_800_000, "manifest too large");
    let mut doc = Document {
        parser: Parser::new_from_str(input),
        anchors: HashMap::new(),
        budget: 4_000_000,
    };
    ensure!(doc.next()? == Event::StreamStart);
    if doc.next()? == Event::StreamEnd {
        return Ok(json!({}));
    }
    let e = doc.next()?;
    let mut value = doc.read(e, 0)?;
    ensure!(
        doc.next()? == Event::DocumentEnd && doc.next()? == Event::StreamEnd,
        "expected one document"
    );
    if value.is_null() {
        value = json!({});
    }
    ensure!(value.is_object(), "expected a mapping");
    if value.get("tools").is_none()
        && let Some(old) = value.get("access")
    {
        value["tools"] = old.clone();
    }
    Ok(value)
}

#[derive(Debug, Deserialize)]
pub struct Harness {
    pub id: String,
    pub host: String,
    pub name: String,
    pub executable: String,
    pub runtime: Option<String>,
    pub providers: Vec<String>,
    pub capabilities: Value,
    #[serde(default)]
    pub version: Value,
    #[serde(flatten)]
    pub metadata: HashMap<String, Value>,
}
impl Harness {
    pub fn parse(text: &str) -> Result<Self> {
        let spec: Self = toml::from_str(text)?;
        for field in [&spec.id, &spec.host, &spec.executable] {
            crate::hub::segment(field)?;
        }
        ensure!(
            spec.capabilities.is_object() && !spec.providers.is_empty(),
            "invalid harness"
        );
        Ok(spec)
    }
    pub fn compatible(&self, version: &str) -> bool {
        let key = |v: &str| {
            v.trim_start_matches('v')
                .split('.')
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
                .ok()
        };
        let Some(candidate) = key(version) else {
            return false;
        };
        if self.version["minimum"]
            .as_str()
            .and_then(key)
            .is_some_and(|v| candidate < v)
        {
            return false;
        }
        !self.version["broken"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|expr| {
                expr.split_whitespace().all(|term| {
                    let Some(target) = key(term.trim_start_matches(['<', '>', '='])) else {
                        return false;
                    };
                    if term.starts_with(">=") {
                        candidate >= target
                    } else if term.starts_with("<=") {
                        candidate <= target
                    } else if term.starts_with('>') {
                        candidate > target
                    } else if term.starts_with('<') {
                        candidate < target
                    } else {
                        candidate == target
                    }
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn yaml_compatibility() -> Result<()> {
        let m = parse(
            "defaults: &d {enabled: off, max: 1:30}\nbot: {<<: *d, enabled: On}\naccess: [board]\nquote: 'no'\nyes: 017\nfrequency: 1e5\nliteral: !!str yes",
        )?;
        assert_eq!(m["bot"], json!({"enabled":true,"max":90}));
        assert_eq!(m["tools"], json!(["board"]));
        assert_eq!(m["True"], 15);
        assert_eq!(m["quote"], "no");
        assert_eq!(m["frequency"], "1e5");
        assert_eq!(m["literal"], "yes");
        assert!(parse("a: [1,").is_err());
        assert!(parse("a: 1\n---\nb: 2").is_err());
        Ok(())
    }
    #[test]
    fn public_harnesses() -> Result<()> {
        let Some(root) = std::env::var_os("REFERENCE") else {
            ensure!(std::env::var_os("CI").is_none());
            return Ok(());
        };
        for id in ["codex", "pi", "claude-code", "antigravity"] {
            let spec = Harness::parse(&std::fs::read_to_string(
                std::path::Path::new(&root).join(format!("runner-rs/harnesses/{id}.toml")),
            )?)?;
            assert_eq!(spec.id, id);
            assert!(spec.compatible("99.0.0"));
            if id == "codex" {
                assert!(!spec.compatible("0.139.0"));
            }
        }
        Ok(())
    }
}
