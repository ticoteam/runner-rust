//! Optional integration fixtures. Only explicit synthetic assignments can start
//! a turn relay. Every upstream request is addressed to the existing test hub.

mod browser;
mod files;
mod hints;
pub mod mcp;
mod relay;
mod session;

pub use files::PublishSummary;
pub use relay::Lease;
pub use session::{Voice, screen_enabled};

use crate::delivery::notices::Notice;
use crate::hub::{Heartbeat, Hub, segment};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::Notify;

struct Shared {
    hub: Hub,
    root: PathBuf,
    state: Mutex<State>,
    publishing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    hints: hints::Hints,
    screen: bool,
    sessions: BTreeMap<String, Session>,
    displays: BTreeSet<u16>,
    voice: BTreeMap<(String, String), Weak<Notify>>,
    browser: Option<bool>,
    model: Option<bool>,
    bots: Option<Vec<String>>,
}

#[derive(Clone)]
struct Session {
    display: u16,
    control: bool,
}

#[derive(Clone)]
pub struct Integrations(Arc<Shared>);

impl Integrations {
    pub fn new(hub: Hub, root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        std::fs::create_dir_all(root)?;
        Ok(Self(Arc::new(Shared {
            hub,
            root: root.canonicalize()?,
            state: Mutex::default(),
            publishing: tokio::sync::Mutex::new(()),
        })))
    }

    pub fn heartbeat(&self, heartbeat: &Heartbeat) {
        let mut state = self.0.state.lock().unwrap();
        state.model = heartbeat.model_exit;
        state.browser = heartbeat.browser_exit;
        state.bots = heartbeat.browser_exit_bots.clone();
    }

    pub fn set_screen(&self, enabled: bool) {
        let mut state = self.0.state.lock().unwrap();
        state.screen = enabled;
        if !enabled {
            state.sessions.clear();
        }
    }

    pub fn screen_status(&self) -> Option<Value> {
        let state = self.0.state.lock().unwrap();
        state.screen.then(|| {
            json!({
                "available":true, "synthetic":true,
                "displays":state.displays.iter().map(|n| format!(":{n}")).collect::<Vec<_>>(),
                "sessions":state.sessions.len()
            })
        })
    }

    pub async fn refresh_screens(&self) -> Result<()> {
        if !self.0.state.lock().unwrap().screen {
            return Ok(());
        }
        let response = self.0.hub.get("runners/me/screen/sessions").await?;
        let mut current = BTreeMap::new();
        for row in response["sessions"].as_array().into_iter().flatten() {
            let Some(id) = row["session_id"].as_str() else {
                continue;
            };
            if segment(id).is_err() {
                continue;
            }
            let display = match &row["display"] {
                Value::Null => 99,
                Value::String(s) => {
                    let Some(n) = s.strip_prefix(':').and_then(|s| s.parse::<u16>().ok()) else {
                        continue;
                    };
                    n
                }
                _ => continue,
            };
            current.insert(
                id.to_owned(),
                Session {
                    display,
                    control: row["control"] == true,
                },
            );
        }
        let mut state = self.0.state.lock().unwrap();
        if state.screen {
            state.sessions = current;
        }
        Ok(())
    }

    pub async fn notice(&self, notice: &Notice) -> Result<()> {
        if matches!(notice.kind.as_str(), "voice_inputs" | "ready" | "reset") {
            self.0
                .state
                .lock()
                .unwrap()
                .voice
                .retain(|(attempt, call), weak| {
                    let Some(wake) = weak.upgrade() else {
                        return false;
                    };
                    if notice.wakes_voice(attempt, call) {
                        wake.notify_one();
                    }
                    true
                });
        }
        if matches!(notice.kind.as_str(), "screen_open" | "ready" | "reset") {
            self.refresh_screens().await?;
        }
        Ok(())
    }

    fn screen_session(&self, id: &str, display: u16, input: bool) -> Result<()> {
        let state = self.0.state.lock().unwrap();
        ensure!(
            state.screen
                && state
                    .sessions
                    .get(id)
                    .is_some_and(|s| s.display == display && (!input || s.control)),
            "screen unavailable"
        );
        Ok(())
    }
}
