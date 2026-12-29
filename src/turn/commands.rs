//! Resolve command items while the ending attempt still owns the output.
//! A missing or ambiguous answer leaves the command with the parked reader.
use super::{Control, Effect, Worker, watch};
use tokio::time::{Instant, sleep_until};

impl Worker {
    pub(super) async fn settle_commands(
        &mut self,
        effects: &mut Vec<Effect>,
        control: &mut watch::Receiver<Control>,
    ) {
        if self.adapter.active() || *control.borrow() != Control::Run {
            return;
        }
        let Some((position, mut check)) = effects.iter().enumerate().find_map(|(at, effect)| {
            let Effect::Event(end) = effect else {
                return None;
            };
            if !matches!(end["kind"].as_str(), Some("turn_completed" | "turn_failed")) {
                return None;
            }
            Some((at, self.adapter.command_check(end)?))
        }) else {
            return;
        };
        let deadline = check.deadline();
        loop {
            if Instant::now() >= deadline || *control.borrow() != Control::Run {
                return;
            }
            let request = check.request();
            let written = tokio::select! {
                biased;
                _ = control.changed() => false,
                _ = sleep_until(deadline) => false,
                result = self.send(&request) => result.is_ok(),
            };
            if !written {
                // Never append another request to a possibly partial line.
                self.output.close_input();
                return;
            }
            let Some((line, page)) = (tokio::select! {
                biased;
                _ = control.changed() => None,
                _ = sleep_until(deadline) => None,
                reply = self.output.terminal_page(&request["id"]) => reply,
            }) else {
                return;
            };
            if let Some(trace) = &self.capture {
                trace.received(&line);
            }
            match check.accept(&page) {
                None => return,
                Some(false) => continue,
                Some(true) => break,
            }
        }
        let ended = check.finish(&mut self.adapter);
        for event in &ended {
            if let Effect::Event(row) = event
                && let Some(item) = row["item_id"].as_str()
            {
                self.output.command_ended(item);
            }
        }
        effects.splice(position..position, ended);
    }
}
