//! Normalize a fixture keystroke once for both browser entry points.
use anyhow::{Result, bail, ensure};
use serde::Serialize;

const ALT: u8 = 1;
const CONTROL: u8 = 2;
const META: u8 = 4;
const SHIFT: u8 = 8;

// Physical key name, shorter spelling (if any), virtual key number.
const NAMED: &[(&str, &str, u8)] = &[
    ("Backspace", "", 8),
    ("Tab", "", 9),
    ("Enter", "Return", 13),
    ("Escape", "Esc", 27),
    ("Space", "", 32),
    ("PageUp", "", 33),
    ("PageDown", "", 34),
    ("End", "", 35),
    ("Home", "", 36),
    ("ArrowLeft", "Left", 37),
    ("ArrowUp", "Up", 38),
    ("ArrowRight", "Right", 39),
    ("ArrowDown", "Down", 40),
    ("Delete", "Del", 46),
];

#[derive(Serialize)]
pub(super) struct Key {
    modifiers: u8,
    pub key: String,
    code: String,
    #[serde(rename = "windowsVirtualKeyCode")]
    vk: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Key {
    pub fn shifted(&self) -> bool {
        self.modifiers & SHIFT != 0
    }

    pub fn shortcut(&self) -> bool {
        self.modifiers & (CONTROL | META) != 0
    }

    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        // The last '+' can itself be the key, as in 'Control++'.
        let (prefix, token) = if input == "+" || input.ends_with("++") {
            (input.trim_end_matches('+'), "+")
        } else if let Some((prefix, token)) = input.rsplit_once('+') {
            ensure!(!prefix.is_empty(), "missing modifier");
            (prefix, token)
        } else {
            ("", input)
        };
        let mut modifiers = 0;
        if !prefix.is_empty() {
            for modifier in prefix.split('+') {
                modifiers |= match modifier.trim().to_ascii_lowercase().as_str() {
                    "option" | "alt" => ALT,
                    "ctrl" | "control" => CONTROL,
                    "command" | "cmd" | "meta" => META,
                    "shift" => SHIFT,
                    _ => bail!("unknown modifier"),
                };
            }
        }
        let key = token.trim();
        ensure!(!key.is_empty(), "missing key");
        let named = NAMED.iter().find(|(name, alias, _)| {
            name.eq_ignore_ascii_case(key) || alias.eq_ignore_ascii_case(key)
        });
        let (key, code, vk, text) = if let Some(&(name, _, vk)) = named {
            let (display, text) = match name {
                "Enter" => (name, Some("\r".to_owned())),
                "Space" => (" ", Some(" ".to_owned())),
                _ => (name, None),
            };
            (display.to_owned(), name.to_owned(), vk, text)
        } else {
            let mut chars = token.chars();
            let c = chars.next().unwrap();
            ensure!(chars.next().is_none(), "unknown key");
            let physical = c.to_ascii_uppercase();
            let (code, vk) = match physical {
                '0'..='9' => (format!("Digit{physical}"), physical as u8),
                'A'..='Z' => (format!("Key{physical}"), physical as u8),
                _ => (String::new(), 0),
            };
            let label = if modifiers & SHIFT == 0 {
                c.to_string()
            } else {
                c.to_uppercase().collect()
            };
            (label.clone(), code, vk, Some(label))
        };
        let mut event = Self {
            modifiers,
            key,
            code,
            vk,
            text,
        };
        if event.shortcut() {
            event.text = None;
        }
        Ok(event)
    }
}
