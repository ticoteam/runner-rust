use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn screen_enabled(setting: Option<&Value>, override_value: Option<&str>, cloud: bool) -> bool {
    let on = |s: &str| {
        matches!(
            s.trim().to_lowercase().as_str(),
            "yes" | "true" | "1" | "on"
        )
    };
    if let Some(text) = override_value.filter(|s| !s.trim().is_empty()) {
        return on(text);
    }
    match setting {
        None => cloud,
        Some(Value::String(text)) => on(text),
        Some(other) => *other == true || other.as_u64() == Some(1),
    }
}

/// A transcript for one synthetic call. Notes are inserted only when changed,
/// including the first input after resuming a process.
#[derive(Default)]
pub struct Voice {
    notes: Option<[u8; 32]>,
    spoken: String,
    current: Option<String>,
    closed: bool,
}

impl Voice {
    pub fn question(&mut self, id: &str, text: &str, notes: &str) -> Result<String> {
        ensure!(
            !self.closed && self.current.is_none(),
            "voice turn unavailable"
        );
        self.current = Some(id.to_owned());
        self.spoken.clear();
        let hash: [u8; 32] = Sha256::digest(notes.as_bytes()).into();
        let mut prompt = String::new();
        if self.notes.replace(hash) != Some(hash) {
            prompt.push_str(&format!("Updated call notes (context only):\n{notes}\n\n"));
        }
        prompt.push_str(&format!("Participant utterance:\n{text}"));
        Ok(prompt)
    }

    pub fn delta(&mut self, id: &str, text: &str) -> Result<()> {
        ensure!(self.current.as_deref() == Some(id), "inactive voice turn");
        ensure!(
            self.spoken.len() + text.len() <= 128 * 1024,
            "voice reply limit"
        );
        self.spoken.push_str(text);
        Ok(())
    }

    pub fn answer(&mut self, id: &str, text: &str) -> Result<String> {
        ensure!(self.current.as_deref() == Some(id), "inactive voice turn");
        self.current = None;
        let spoken = self.spoken.trim();
        let text = text.trim();
        Ok(if text.starts_with(spoken) {
            text.to_owned()
        } else if spoken.ends_with(text) {
            spoken.to_owned()
        } else {
            format!("{spoken}\n\n{text}")
        })
    }

    pub fn interrupt(&mut self) -> Option<String> {
        self.spoken.clear();
        self.current.take()
    }

    pub fn close(&mut self) {
        self.interrupt();
        self.closed = true;
    }
}

/// A page model supplied by a synthetic exit. It never launches a real browser
/// or fetches a URL. References expire after a read or navigation.
#[derive(Default)]
pub(super) struct Browser {
    generation: u64,
    page: Value,
    refs: Vec<(String, usize)>,
}

impl Browser {
    pub fn navigate(&mut self, page: Value) -> Result<()> {
        ensure!(
            page["elements"].as_array().is_some_and(|a| a.len() <= 500),
            "invalid page"
        );
        self.page = page;
        self.refs.clear();
        Ok(())
    }

    pub fn command(&mut self, input: &Value) -> Result<Value> {
        ensure!(!self.page.is_null(), "no open page");
        let verb = input["verb"].as_str().unwrap_or_default();
        if verb == "read" {
            self.generation += 1;
            self.refs.clear();
            let mut outline = vec![];
            for (i, node) in self.page["elements"].as_array().unwrap().iter().enumerate() {
                let id = format!("e{}-{}", self.generation, i + 1);
                let mut item = json!({"ref":id,"role":node["role"],"label":node["label"]});
                if node["type"] != "password" {
                    item["value"] = node["value"].clone();
                }
                self.refs.push((id, i));
                outline.push(item);
            }
            return Ok(json!({"title":self.page["title"],"elements":outline}));
        }
        let (_, i) = self
            .refs
            .iter()
            .find(|(id, _)| input["ref"].as_str() == Some(id.as_str()))
            .ok_or_else(|| anyhow::anyhow!("stale element"))?;
        let node = &mut self.page["elements"][*i];
        ensure!(node["disabled"] != true, "element disabled");
        match verb {
            "click" if node["role"] == "button" => node["clicked"] = json!(true),
            "fill" if node["role"] == "textbox" && node["type"] != "password" => {
                ensure!(
                    input["value"].as_str().is_some_and(|s| s.len() <= 4096),
                    "invalid text"
                );
                node["value"] = input["value"].clone();
            }
            _ => anyhow::bail!("unsupported page action"),
        }
        Ok(json!({"ok":true,"ref":input["ref"]}))
    }
}
