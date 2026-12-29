//! Parse employee manifests without executing tags, and read harness capability data.
use anyhow::{Result, bail, ensure};
mod catalog;
mod compatibility;
mod tools;

pub use catalog::{Auth, Capabilities, Catalog, Harness, Install, Login, SignInStatus, Update};
pub use compatibility::{Versions, newer, version_key};
pub use tools::{Located, ToolStatus, search_path};

use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};
use yaml_rust2::{
    parser::{Event, Parser},
    scanner::TScalarStyle,
};

fn scalar(s: String, style: TScalarStyle, tag: Option<yaml_rust2::parser::Tag>) -> Value {
    let resolve = match tag {
        None => style == TScalarStyle::Plain,
        Some(tag) => {
            matches!(tag.handle.as_str(), "!!" | "tag:yaml.org,2002:")
                && matches!(tag.suffix.as_str(), "null" | "bool" | "int" | "float")
        }
    };
    if !resolve {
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
    static INTEGER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?(?:0|0[0-7_]+|0x[0-9a-fA-F_]+|0b[01_]+|[1-9][0-9_]*(?::[0-5]?[0-9])*)$")
            .unwrap()
    });
    static FLOAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?(?:[0-9][0-9_]*\.[0-9_]*|\.[0-9_]+)(?:[eE][+-][0-9]+)?$").unwrap()
    });
    if INTEGER.is_match(&s)
        && let Some(number) = integer(&s)
    {
        return json!(number);
    }
    if FLOAT.is_match(&s)
        && let Ok(number) = s.replace('_', "").parse::<f64>()
        && number.is_finite()
    {
        return json!(number);
    }
    Value::String(s)
}

fn integer(raw: &str) -> Option<i64> {
    let sign = if raw.starts_with('-') { -1 } else { 1 };
    let body = raw.trim_start_matches(['+', '-']).replace('_', "");
    let mut parts = body.split(':');
    let part = parts.next()?;
    let (base, digits) = match part {
        "0" if raw.ends_with('_') => return None,
        _ if part.starts_with("0x") => (16, &part[2..]),
        _ if part.starts_with("0b") => (2, &part[2..]),
        _ if part.starts_with('0') => (8, part),
        _ => (10, part),
    };
    let head = i64::from_str_radix(digits, base).ok()?;
    let total = parts.try_fold(head, |n, part| {
        n.checked_mul(60)?.checked_add(part.parse().ok()?)
    })?;
    Some(total * sign)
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
            Event::Scalar(text, style, id, tag) => (id, scalar(text, style, tag)),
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
                        Value::Object(_) | Value::Array(_) => bail!("non-scalar key"),
                        key => py_str(&key),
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

/// Prefer the current spelling even if the file turns out to contain invalid YAML.
pub fn manifest_path(folder: &Path) -> PathBuf {
    let current = folder.join("bot.yaml");
    let old = folder.join("employee.yaml");
    if !current.is_file() && old.is_file() {
        old
    } else {
        current
    }
}

pub fn read(folder: &Path) -> Result<Value> {
    use std::io::Read;
    let mut input = String::new();
    std::fs::File::open(manifest_path(folder))?
        .take(1_800_001)
        .read_to_string(&mut input)?;
    parse(&input)
}

/// Null is an explicit override, so a legacy name only fills an absent field.
pub fn pick<'a>(doc: &'a Value, current: &str, legacy: &str) -> Option<&'a Value> {
    doc.get(current).or_else(|| doc.get(legacy))
}

pub fn tools_of(doc: &Value) -> &Value {
    pick(doc, "tools", "access").unwrap_or(&Value::Null)
}

pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap_or_default();
            if f.fract() == 0. && f.abs() < 1e16 {
                format!("{f:.1}")
            } else {
                f.to_string()
            }
        }
        _ => value.to_string(),
    }
}

pub fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.) => String::new(),
        Some(Value::Array(a)) if a.is_empty() => String::new(),
        Some(Value::Object(o)) if o.is_empty() => String::new(),
        Some(v) => py_str(v),
    }
}

/// Older bot files described Antigravity as a Gemini harness. Preserve only the
/// combinations the server migration moved, including the Flash rename.
pub fn matches_runtime(doc: &Value, expected: &Value) -> bool {
    if !doc.is_object() || !expected.is_object() {
        return false;
    }
    let omitted = |k: &str| doc[k].is_null() || doc[k] == "";
    let agrees = |k: &str| omitted(k) || doc[k] == expected[k];
    if agrees("runtime") && agrees("model") {
        return true;
    }
    let migrated =
        doc["harness"] == "antigravity" || (omitted("harness") && doc["model"] == "gemini-4-neon");
    let renamed = doc["model"] == "gemini-3.8-flash" && expected["model"] == "gemini-4-hydrogen";
    expected["runtime"] == "antigravity"
        && migrated
        && (omitted("runtime") || doc["runtime"] == "gemini")
        && (agrees("model") || renamed)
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
