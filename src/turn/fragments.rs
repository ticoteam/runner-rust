//! Combine provider fragments before allocating durable sequence numbers.
//! Once sequenced, a row is immutable even across retries and restarts.
use super::{Control, Effect, Report, Store, Worker};
use serde_json::Value;
use tokio::{
    sync::watch,
    time::{Duration, Instant, timeout_at},
};

const ROW_BYTES: usize = 16 * 1024;
const WINDOW: Duration = Duration::from_millis(50);

fn fragment(effect: &Effect) -> Option<&str> {
    let Effect::Event(event) = effect else {
        return None;
    };
    if event["kind"] != "delta" || event.get("voice_turn").is_some() {
        return None;
    }
    event["text"].as_str()
}

pub(super) fn joined(batch: Vec<Effect>) -> Vec<Effect> {
    if batch.len() < 2 {
        return batch;
    }
    let mut out = Vec::with_capacity(batch.len());
    for effect in batch {
        if let Some(text) = fragment(&effect)
            && let Effect::Event(Value::Object(fields)) = &effect
            && let Some(last) = out.last_mut()
            && fragment(last).is_some_and(|prefix| prefix.len() + text.len() <= ROW_BYTES)
            && let Effect::Event(Value::Object(previous)) = last
            && previous.len() == fields.len()
            && fields
                .iter()
                .all(|(k, v)| k == "text" || previous.get(k) == Some(v))
            && let Some(Value::String(prefix)) = previous.get_mut("text")
        {
            prefix.push_str(text);
        } else {
            out.push(effect);
        }
    }
    out
}

pub(super) const TOOL_ROWS: usize = 64;

pub(super) fn pi_tool(effect: &Effect) -> bool {
    matches!(effect, Effect::Event(row) if row["kind"] == "tool"
        && matches!(row["phase"].as_str(),Some("tool_execution_start" | "tool_execution_end"))
        && row.get("voice_turn").is_none())
}

impl Worker {
    // Enter only after the outer select has accepted a provider read. A
    // cancelled read must never discard previously parsed output or writes.
    pub(super) async fn gather(
        &mut self,
        batch: Vec<Effect>,
        store: &Store,
        id: &str,
        report: &mut Report,
        control: &mut watch::Receiver<Control>,
    ) -> Vec<Effect> {
        let mut batch = self.gather_text(batch, store, id, report, control).await;
        // A tool can arrive alone or end a text gather. Never wait for
        // its partner or run the adapter past an unrelated record.
        if batch.last().is_some_and(pi_tool)
            && batch.iter().all(|e| pi_tool(e) || fragment(e).is_some())
        {
            let mut remaining = 256 * 1024;
            for _ in 1..TOOL_ROWS {
                if *control.borrow() != Control::Run {
                    break;
                }
                let Some(line) = self.output.ready_pi_tool(remaining) else {
                    break;
                };
                remaining -= line.len();
                let next = self.line(store, id, &line);
                let more = matches!(next.as_slice(), [effect] if pi_tool(effect));
                batch.extend(next);
                if !more {
                    break;
                }
            }
        }
        batch
    }

    async fn gather_text(
        &mut self,
        mut batch: Vec<Effect>,
        store: &Store,
        id: &str,
        report: &mut Report,
        control: &mut watch::Receiver<Control>,
    ) -> Vec<Effect> {
        // Match the ready queue drain even on first output. Never start a
        // timed wait until an earlier row has already been published.
        let wait = report.output_seen;
        let [first] = batch.as_slice() else {
            return batch;
        };
        let Some(text) = fragment(first) else {
            return batch;
        };
        let mut size = text.len();
        if let Effect::Event(row) = first {
            report.observe(store, id, "delta", row);
        }
        let until = Instant::now() + WINDOW;
        while size < ROW_BYTES && Instant::now() < until && *control.borrow() == Control::Run {
            let record = if wait {
                tokio::select! {
                    biased;
                    _ = control.changed() => break,
                    result = timeout_at(until,self.output.next_line()) => result.ok(),
                }
            } else {
                self.output.ready_line()
            };
            let Some(Ok(Some(line))) = record else { break };
            let next = self.line(store, id, &line);
            let mut boundary = false;
            for effect in &next {
                if let Some(text) = fragment(effect)
                    && let Effect::Event(row) = effect
                {
                    size += text.len();
                    report.observe(store, id, "delta", row);
                } else {
                    boundary = true;
                    break;
                }
            }
            batch.extend(next);
            if boundary {
                break;
            }
        }
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn word(text: &str) -> Effect {
        Effect::Event(json!({"kind":"delta","thread_id":"thread","turn_id":"t","text":text}))
    }
    #[test]
    fn all_metadata_and_controls_separate_adjacent_words() {
        let thought =
            |s: &str| Effect::Event(json!({"kind":"delta","delta_kind":"thought","text":s}));
        let voice = || Effect::Event(json!({"kind":"delta","voice_turn":null,"text":"say"}));
        let tool = || Effect::Event(json!({"kind":"tool","text":"read"}));
        let distinct = || {
            Effect::Event(json!({"kind":"delta","thread_id":"other","turn_id":"t","text":"else"}))
        };
        assert_eq!(
            joined(vec![
                word("one "),
                word("two"),
                thought("a"),
                thought("b"),
                word("three"),
                tool(),
                word("four"),
                distinct(),
                voice(),
                voice(),
                word("a"),
                Effect::Close,
                word("b")
            ]),
            vec![
                word("one two"),
                thought("ab"),
                word("three"),
                tool(),
                word("four"),
                distinct(),
                voice(),
                voice(),
                word("a"),
                Effect::Close,
                word("b")
            ]
        );
    }

    #[test]
    fn separate_items_and_voice_frames_never_merge() {
        let item = |id: &str| Effect::Event(json!({"kind":"delta","item_id":id,"text":"hello"}));
        let voice = || Effect::Event(json!({"kind":"delta","voice_turn":3,"text":"hello"}));
        assert_eq!(
            joined(vec![item("a"), item("b"), voice(), voice()]),
            vec![item("a"), item("b"), voice(), voice()]
        );
    }

    #[test]
    fn join_boundary_counts_bytes_without_splitting_unicode() {
        let piece = "猫!".repeat(2048);
        assert_eq!(
            joined(vec![word(&piece), word(&piece), word("x")]),
            vec![word(&piece.repeat(2)), word("x")]
        );
    }
}
