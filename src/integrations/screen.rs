//! The only display source here is a fixed in-memory RFB test vector.
//! Session rows select an existing fixture, never a network address.
mod displays;
#[cfg(all(test, target_os = "linux"))]
mod managed_tests;

pub use displays::{DisplayClaim, DisplayFixture, DisplayHolder, DisplaySocket, ServerStart};

use super::{Integrations, Shared};
use crate::hub::{Hub, segment};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::Notify,
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

const LIMIT: usize = 16;
const SESSIONS: &str = "runners/me/screen/sessions";

struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A managed screen is off or its main server is down. The turn can still run
/// without a display, so the relay can tell this apart from other errors.
#[derive(Debug)]
pub(super) struct NoDisplay;

impl fmt::Display for NoDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("screen unavailable")
    }
}

impl std::error::Error for NoDisplay {}

#[derive(Default)]
pub(super) struct Screen {
    enabled: bool,
    managed: bool,
    sessions: BTreeMap<String, Session>,
    displays: displays::Displays,
    epoch: u64,
    worker: Option<Worker>,
}

struct Session {
    display: u32,
    control: bool,
}

struct Worker {
    wake: Arc<Notify>,
    _poll: Task,
    viewers: BTreeMap<String, (u32, Task)>,
}

impl Screen {
    pub(super) fn reserve_display(&mut self, bot: Option<String>) -> Result<u16> {
        let n = if self.managed {
            ensure!(self.enabled, NoDisplay);
            self.displays.lend(bot).ok_or(NoDisplay)?
        } else {
            ensure!(self.enabled, "screen disabled");
            self.displays.lend_plain(bot).context("display capacity")?
        };
        self.epoch += 1;
        // Only a shared main display can be this high. The relay holds a u16.
        u16::try_from(n).map_err(|_| {
            self.displays.release(n);
            NoDisplay.into()
        })
    }

    pub(super) fn release_display(&mut self, n: u16) {
        let n = u32::from(n);
        if !self.displays.release(n) {
            return;
        }
        self.epoch += 1;
        self.sessions.retain(|_, s| s.display != n);
        if let Some(worker) = &mut self.worker {
            worker.viewers.retain(|_, (display, _)| *display != n);
        }
    }

    fn stop_screen(&mut self) {
        self.worker = None;
        self.sessions.clear();
        self.epoch += 1;
    }
}

impl Integrations {
    /// The direct turn relay fixture has no hub-facing WebSocket worker.
    pub fn set_screen(&self, enabled: bool) {
        let state = &mut self.0.state.lock().unwrap().screen;
        state.stop_screen();
        state.managed = false;
        state.enabled = enabled;
    }

    pub fn screen_status(&self) -> Option<Value> {
        let state = &self.0.state.lock().unwrap().screen;
        state.enabled.then(|| {
            json!({
                "available":true, "synthetic":true,
                "displays":state.displays.turns().keys().map(|n| format!(":{n}")).collect::<Vec<_>>(),
                "sessions":state.sessions.len()
            })
        })
    }

    /// Describe the synthetic computer. Call this before `managed_screen` on
    /// each supervisor pass. A repeated fixture changes nothing.
    pub fn screen_displays(&self, fixture: DisplayFixture) {
        let state = &mut self.0.state.lock().unwrap().screen;
        state.displays.describe(fixture);
    }

    pub(crate) fn managed_screen(
        &self,
        enabled: bool,
        fixture: bool,
        features: &Value,
    ) -> Option<Value> {
        let state = &mut self.0.state.lock().unwrap().screen;
        let requested = enabled && fixture && features["screen_v1"] == true;
        state.managed = true;
        state.enabled = requested && cfg!(target_os = "linux");
        if !state.enabled {
            state.stop_screen();
            state.displays.stop();
            return requested.then(|| json!({"available":false,"reason":"Linux only for now"}));
        }
        if let Err(reason) = state.displays.supervise() {
            state.enabled = false;
            state.stop_screen();
            return Some(json!({"available":false,"reason":reason}));
        }
        let mut report = json!({"available":true,"width":1440,"height":900});
        if features["screen_displays_v1"] == true {
            let displays: Vec<_> = state
                .displays
                .turns()
                .iter()
                .filter_map(|(n, bot)| Some(json!({"display":format!(":{n}"),"bot":bot.as_ref()?})))
                .collect();
            if !displays.is_empty() {
                report["displays"] = Value::Array(displays);
            }
        }
        Some(report)
    }

    /// Start polling only after the final, possibly reduced heartbeat succeeds.
    pub(crate) fn screen_accepted(&self, names: &Value) {
        let state = &mut self.0.state.lock().unwrap().screen;
        if !state.managed || !state.enabled {
            return;
        }
        if !names
            .as_array()
            .is_some_and(|list| list.iter().any(|name| name == "screen_v1"))
        {
            state.stop_screen();
            return;
        }
        state.worker.get_or_insert_with(|| {
            let wake = Arc::new(Notify::new());
            let poll = poll_sessions(Arc::downgrade(&self.0), self.0.hub.clone(), wake.clone());
            Worker {
                wake,
                _poll: Task(tokio::spawn(poll)),
                viewers: BTreeMap::new(),
            }
        });
    }

    pub(crate) fn wake_screen(&self) {
        if let Some(worker) = &self.0.state.lock().unwrap().screen.worker {
            worker.wake.notify_one();
        }
    }

    pub(super) fn screen_session(&self, id: &str, display: u16, input: bool) -> Result<()> {
        let state = &self.0.state.lock().unwrap().screen;
        ensure!(
            state.enabled
                && state
                    .sessions
                    .get(id)
                    .is_some_and(|s| s.display == u32::from(display) && (!input || s.control)),
            "screen unavailable"
        );
        Ok(())
    }

    pub async fn refresh_screens(&self) -> Result<()> {
        let epoch = {
            let state = &self.0.state.lock().unwrap().screen;
            if !state.enabled || state.managed {
                return Ok(());
            }
            state.epoch
        };
        let response = self.0.hub.get(SESSIONS).await?;
        let state = &mut self.0.state.lock().unwrap().screen;
        if state.epoch == epoch && state.enabled && !state.managed {
            state.sessions = parse(&response, state);
        }
        Ok(())
    }
}

fn parse(answer: &Value, state: &Screen) -> BTreeMap<String, Session> {
    let mut current = BTreeMap::new();
    for row in answer["sessions"].as_array().into_iter().flatten() {
        let Some(id) = row["session_id"].as_str() else {
            continue;
        };
        if segment(id).is_err() || id.contains('.') {
            continue;
        }
        let display = match &row["display"] {
            Value::Null if state.managed => match state.displays.main() {
                Some(n) => n,
                None => continue,
            },
            Value::Null => displays::FIRST,
            Value::String(s) => {
                let Some(n) = s.strip_prefix(':').and_then(|v| v.parse::<u32>().ok()) else {
                    continue;
                };
                if *s != format!(":{n}") || !state.displays.turns().contains_key(&n) {
                    continue;
                }
                n
            }
            _ => continue,
        };
        current.entry(id.to_owned()).or_insert(Session {
            display,
            control: !state.managed && row["control"] == true,
        });
        if current.len() >= LIMIT {
            break;
        }
    }
    current
}

impl Worker {
    fn connect(&mut self, hub: &Hub, sessions: &BTreeMap<String, Session>) {
        self.viewers.retain(|id, (display, task)| {
            !task.0.is_finished()
                && sessions
                    .get(id)
                    .is_some_and(|session| session.display == *display)
        });
        for (id, session) in sessions {
            if self.viewers.len() >= LIMIT {
                break;
            }
            self.viewers.entry(id.clone()).or_insert_with(|| {
                let hub = hub.clone();
                let id = id.clone();
                let task = tokio::spawn(async move {
                    let _ = timeout(Duration::from_secs(3660), serve(&hub, &id)).await;
                });
                (session.display, Task(task))
            });
        }
    }
}

// The worker must not keep its owner alive across I/O or a sleep. A reply
// from a prior worker or a recycled display number owns no current lease.
async fn poll_sessions(owner: Weak<Shared>, hub: Hub, wake: Arc<Notify>) {
    while let Some(epoch) = owner
        .upgrade()
        .map(|s| s.state.lock().unwrap().screen.epoch)
    {
        let result = timeout(Duration::from_secs(5), hub.get(SESSIONS)).await;
        let pushed = {
            let Some(shared) = owner.upgrade() else {
                return;
            };
            let integrations = Integrations(shared);
            let pushed = integrations.relay_pushed();
            let state = &mut integrations.0.state.lock().unwrap().screen;
            if let Ok(Ok(answer)) = result
                && state.epoch == epoch
            {
                let sessions = parse(&answer, state);
                let Some(worker) = &mut state.worker else {
                    return;
                };
                if !Arc::ptr_eq(&worker.wake, &wake) {
                    return;
                }
                worker.connect(&hub, &sessions);
                state.sessions = sessions;
            }
            pushed
        };
        tokio::select! {
            _ = sleep(Duration::from_secs(if pushed { 20 } else { 10 })) => {}
            _ = wake.notified() => {}
        }
    }
}

// RFB 3.8, a single fixture pixel at the origin. The test peer uses one
// binary message per step. Nothing received here reaches a turn or device.
const VERSION: &[u8] = b"RFB 003.008\n";
const INITIAL: &[u8] = &[
    5, 160, 3, 132, // 1440 x 900
    32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, // little endian, true colour
    0, 0, 0, 4, b'T', b'e', b's', b't',
];
const PIXEL: &[u8] = &[
    0, 0, 0, 1, // framebuffer update, one rectangle
    0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, // raw, 1 x 1
    72, 130, 35, 0,
];

async fn serve(hub: &Hub, id: &str) -> Result<()> {
    let path = format!("runners/me/screen/{id}/ws");
    let http = hub.request(&path, None)?.build()?;
    let mut url = http.url().clone();
    ensure!(url.set_scheme("ws").is_ok(), "invalid fixture scheme");
    let mut request = url.as_str().into_client_request()?;
    request
        .headers_mut()
        .insert("authorization", http.headers()["authorization"].clone());
    request
        .headers_mut()
        .insert("user-agent", "Tico-Client/0.2.1".parse()?);
    let limits = WebSocketConfig::default()
        .max_frame_size(Some(4096))
        .max_message_size(Some(4096));
    let (mut socket, _) = timeout(
        Duration::from_secs(5),
        connect_async_with_config(request, Some(limits), false),
    )
    .await??;
    const STEPS: [(&[u8], &[u8]); 3] = [(VERSION, &[1, 1]), (&[1], &[0; 4]), (&[1], INITIAL)];
    let mut steps = STEPS.into_iter();
    socket.send(Message::binary(VERSION)).await?;
    while let Some(message) = socket.next().await {
        let bytes = match message? {
            Message::Binary(bytes) => bytes,
            Message::Close(_) => break,
            _ => continue,
        };
        let reply = match steps.next() {
            Some((expected, reply)) if bytes.as_ref() == expected => reply,
            None if matches!(bytes.as_ref(), [3, 0 | 1, 0, 0, 0, 0, 0, 1, 0, 1]) => PIXEL,
            _ => break,
        };
        socket.send(Message::binary(reply)).await?;
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn turn_displays_are_leased_named_and_view_only() -> Result<()> {
        let root = tempfile::tempdir()?;
        let manager = Integrations::new(Hub::new("http://127.0.0.1:10878")?, root.path())?;
        let plain = json!({"screen_v1":true});
        let detailed = json!({"screen_v1":true,"screen_displays_v1":true});
        let report = |features| manager.managed_screen(true, true, features).unwrap();
        assert!(report(&detailed).get("displays").is_none());
        let opts = json!({"synthetic_integrations":{"screen":true,"bot":"ops"}});
        let lease = manager.start_turn("one", &opts).await?;
        assert_eq!(lease.environment()["SYNTHETIC_DISPLAY"], ":121");
        assert!(report(&plain).get("displays").is_none());
        assert_eq!(
            report(&detailed)["displays"],
            json!([{"display":":121","bot":"ops"}])
        );
        let answer = json!({"sessions":[{"session_id":"a","display":":121","control":true}]});
        {
            let state = &mut manager.0.state.lock().unwrap().screen;
            state.sessions = parse(&answer, state);
        }
        manager.screen_session("a", 121, false)?;
        assert!(manager.screen_session("a", 121, true).is_err());
        assert!(manager.screen_session("a", 99, false).is_err());
        drop(lease);
        assert!(report(&detailed).get("displays").is_none());
        let second = manager.start_turn("two", &opts).await?;
        assert_eq!(second.environment()["SYNTHETIC_DISPLAY"], ":121");
        assert!(manager.screen_session("a", 121, false).is_err());
        Ok(())
    }
}
