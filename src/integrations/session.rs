use anyhow::{Result, ensure};
use serde_json::Value;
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
