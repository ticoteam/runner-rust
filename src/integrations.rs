//! Optional integration fixtures. Only explicit synthetic assignments can start
//! a turn relay. Every upstream request is addressed to the existing test hub.

mod browser;
mod files;
mod hints;
pub mod mcp;
mod relay;
mod screen;
mod session;

pub use files::PublishSummary;
pub use relay::Lease;
pub use session::{Voice, screen_enabled};

use crate::delivery::notices::Notice;
use crate::hub::{Heartbeat, Hub};
use anyhow::Result;
use std::collections::BTreeMap;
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
    screen: screen::Screen,
    managed_browser: browser::Managed,
    voice: BTreeMap<(String, String), Weak<Notify>>,
    browser: Option<bool>,
    model: Option<bool>,
    bots: Option<Vec<String>>,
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
            self.wake_screen();
        }
        Ok(())
    }
}
