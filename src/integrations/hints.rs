//! Poll fast until both a successful heartbeat and a live event stream
//! establish that the hub can wake this runner.
use super::{Integrations, State};
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Hints {
    voice: bool,
    relay: bool,
    last: Option<Instant>,
    release: Option<Value>,
}

impl State {
    fn wake_calls(&mut self) {
        self.voice.retain(|_, listener| {
            if let Some(listener) = listener.upgrade() {
                listener.notify_one();
                true
            } else {
                false
            }
        });
    }
}

impl Integrations {
    pub(crate) fn accepted_offers(&self, names: &Value) {
        let has = |name: &str| {
            names
                .as_array()
                .is_some_and(|items| items.iter().any(|v| v == name))
        };
        let mut state = self.0.state.lock().unwrap();
        if state.hints.voice && !has("voice_inputs_v1") {
            state.wake_calls();
        }
        state.hints.voice = has("voice_inputs_v1");
        state.hints.relay = has("relay_hints_v1");
    }

    pub(crate) fn disconnected(&self) {
        let mut state = self.0.state.lock().unwrap();
        if state.hints.last.take().is_some() {
            state.wake_calls();
        }
    }

    pub(crate) fn stream_ready(&self, release: &Value) {
        let mut state = self.0.state.lock().unwrap();
        let hints = &mut state.hints;
        if hints.release.as_ref().is_some_and(|prior| prior != release) {
            hints.voice = false;
            hints.relay = false;
        }
        hints.release = Some(release.clone());
        hints.last = Some(Instant::now());
    }

    pub(crate) fn heard(&self) {
        if let Some(last) = &mut self.0.state.lock().unwrap().hints.last {
            *last = Instant::now();
        }
    }

    pub(crate) fn turn_stream_live(&self) -> bool {
        self.0.state.lock().unwrap().hints.last.is_some()
    }

    pub(crate) fn relay_pushed(&self) -> bool {
        let state = self.0.state.lock().unwrap();
        state.hints.relay
            && state
                .hints
                .last
                .is_some_and(|at| at.elapsed() < Duration::from_secs(55))
    }

    pub(crate) fn voice_interval(&self) -> Duration {
        let state = self.0.state.lock().unwrap();
        if state.hints.voice
            && state
                .hints
                .last
                .is_some_and(|at| at.elapsed() < Duration::from_secs(25))
        {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(400)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn hints_need_both_channels_and_recover_independently() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let events = Integrations::new(Hub::new("http://127.0.0.1:10878")?, temp.path())?;
        let (wake, _guard) = events.voice_listener("attempt", "call");
        let every = |millis| assert_eq!(events.voice_interval(), Duration::from_millis(millis));
        let both = json!(["relay_hints_v1", "voice_inputs_v1"]);
        events.accepted_offers(&both);
        every(400);
        assert!(!events.relay_pushed());
        events.stream_ready(&json!("one"));
        every(3000);
        tokio::time::advance(Duration::from_secs(25)).await;
        every(400);
        assert!(events.relay_pushed());
        tokio::time::advance(Duration::from_secs(30)).await;
        assert!(!events.relay_pushed());
        events.heard();
        every(3000);
        events.accepted_offers(&json!(["relay_hints_v1"]));
        tokio::time::timeout(Duration::from_millis(1), wake.notified()).await?;
        every(400);
        assert!(events.relay_pushed());
        events.accepted_offers(&both);
        events.disconnected();
        tokio::time::timeout(Duration::from_millis(1), wake.notified()).await?;
        events.heard();
        every(400);
        events.stream_ready(&json!("one"));
        every(3000);
        events.stream_ready(&json!("two"));
        every(400);
        assert!(!events.relay_pushed());
        events.accepted_offers(&json!(["voice_inputs_v1"]));
        every(3000);
        assert!(!events.relay_pushed());
        Ok(())
    }
}
