//! What a kept Antigravity process says after its turn has ended. The parked
//! reader passes frames in and writes out what `poll` returns. Everything here
//! stays in memory, because a kept process never outlives its runner.
use crate::{
    hub::{Hub, Refusal, segment},
    redaction::mask_fixture,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    task::JoinHandle,
    time::{Instant, Sleep, sleep, sleep_until},
};

const TEXT_CHARS: usize = 6000;
const TITLE_CHARS: usize = 200;
/// The hub refuses a report that names more asks than this.
const ASKS: usize = 10;
const UNTITLED: &str = "an action it gave no name";
/// A reply with no usage update ends after this much silence.
const QUIET: Duration = Duration::from_secs(20);
/// An ask just after a reply, or words just after an ask, share one wake.
const SETTLE: Duration = Duration::from_secs(2);
const HOLD: Duration = Duration::from_secs(30 * 60);
const TRIES: u32 = 6;
const EVERY: Duration = Duration::from_secs(10);

/// One keep of one process, reported at most once under its last attempt.
pub struct Late {
    hub: Hub,
    attempt: String,
    session: String,
    markers: Vec<String>,
    /// Unmasked words for the wake or, once that went, for the next turn.
    text: String,
    asked: Vec<String>,
    held: VecDeque<Ask>,
    due: Option<Pin<Box<Sleep>>>,
    until: Option<Instant>,
    wake: Wake,
}

enum Wake {
    Open,
    Sent(JoinHandle<Option<bool>>),
    /// The bot woke, or the hub's answer is not known.
    Settled,
    /// The hub woke no one, so no turn will answer an ask.
    Unheard,
}

struct Ask {
    id: Value,
    allow: Option<Value>,
}

impl Ask {
    fn reply(self, give: bool) -> Value {
        let outcome = match self.allow.filter(|_| give) {
            Some(option) => json!({"outcome":"selected","optionId":option}),
            None => json!({"outcome":"cancelled"}),
        };
        json!({"jsonrpc":"2.0","id":self.id,"result":{"outcome":outcome}})
    }
}

/// What the thread's next turn takes over along with the process.
pub struct Handoff {
    /// Write these before anything else that turn sends.
    pub replies: Vec<Value>,
    /// Start that turn's reply with this, as its own paragraph. It is already
    /// masked, and empty when there is nothing to add.
    pub text: String,
}

/// The one-time option of a tool permission. A question's options are answers,
/// so none of them is ever chosen for the user.
fn allow_once(params: &Value) -> Option<Value> {
    let question = params["toolCall"]["toolCallId"]
        .as_str()
        .is_some_and(|id| id.starts_with("interaction_"));
    let option = params["options"]
        .as_array()?
        .iter()
        .find(|option| option["kind"] == "allow_once")?;
    let id = option["optionId"].as_str()?;
    (!question && !id.trim().is_empty()).then(|| json!(id))
}

impl Late {
    /// `relay_keys` are masked along with the attempt's own `config.env`.
    pub fn new(hub: Hub, attempt: &Value, session: &str, relay_keys: &[String]) -> Result<Self> {
        ensure!(!session.is_empty(), "missing provider session");
        let env = attempt["config"]["env"].as_object();
        Ok(Self {
            hub,
            attempt: segment(attempt["id"].as_str().unwrap_or_default())?.to_owned(),
            session: session.to_owned(),
            markers: env
                .into_iter()
                .flat_map(|env| env.values())
                .filter_map(Value::as_str)
                .chain(relay_keys.iter().map(String::as_str))
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect(),
            text: String::new(),
            asked: Vec::new(),
            held: VecDeque::new(),
            due: None,
            until: None,
            wake: Wake::Open,
        })
    }

    /// Whether the process must stay past its idle limit.
    pub fn holding(&self) -> bool {
        self.until.is_some_and(|until| Instant::now() < until)
    }

    /// Read one frame from the parked process. True means this is a permission
    /// held for the next turn, so the caller must not answer it. Any other
    /// frame still needs the caller's usual handling.
    pub fn receive(&mut self, frame: &Value) -> bool {
        let params = &frame["params"];
        if params["sessionId"] != self.session {
            return false;
        }
        let id = &frame["id"];
        match frame["method"].as_str() {
            Some("session/request_permission") if id.is_string() || id.is_number() => {
                self.ask(id, params)
            }
            Some("session/update") if id.is_null() => {
                self.update(&params["update"]);
                false
            }
            _ => false,
        }
    }

    fn ask(&mut self, id: &Value, params: &Value) -> bool {
        // Incomplete parked requests cannot transfer to another attempt.
        if !params["toolCall"].is_object()
            || matches!(self.wake, Wake::Unheard)
            || self.held.len() >= ASKS
        {
            return false;
        }
        self.held.push_back(Ask {
            id: id.clone(),
            allow: allow_once(params),
        });
        self.hold();
        if self.open() {
            let title = params["toolCall"]["title"].as_str().unwrap_or_default();
            let title = match title.trim() {
                "" => UNTITLED.to_owned(),
                title => self.mask(title, TITLE_CHARS),
            };
            self.asked.push(title);
            self.due_in(SETTLE);
        }
        true
    }

    fn update(&mut self, update: &Value) {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let Some(text) = update["content"]["text"].as_str() else {
                    return;
                };
                // Read ahead far enough to recognize a value, in any encoding
                // the mask knows, that starts before the cut.
                let longest = self.markers.iter().map(String::len).max().unwrap_or(0);
                let room = (TEXT_CHARS + longest * 6).saturating_sub(self.text.chars().count());
                self.text.extend(text.chars().take(room));
                if self.open() && !self.text.trim().is_empty() {
                    self.hold();
                    self.due_in(QUIET);
                }
            }
            Some("usage_update") if self.open() && !self.text.trim().is_empty() => {
                self.due_in(SETTLE);
            }
            _ => {}
        }
    }

    fn open(&self) -> bool {
        matches!(self.wake, Wake::Open)
    }

    /// The first words or ask start the hold. Nothing later extends it.
    fn hold(&mut self) {
        self.until.get_or_insert_with(|| Instant::now() + HOLD);
    }

    /// While an ask waits, speaking on can only bring the wake forward.
    fn due_in(&mut self, wait: Duration) {
        let at = Instant::now() + wait;
        match &mut self.due {
            Some(due) if !self.held.is_empty() && due.deadline() <= at => {}
            Some(due) => due.as_mut().reset(at),
            None => self.due = Some(Box::pin(sleep_until(at))),
        }
    }

    /// Mask before the final cut, or half a value could survive at the edge.
    fn mask(&self, raw: &str, chars: usize) -> String {
        let limit = raw
            .char_indices()
            .nth(chars)
            .map_or(raw.len(), |(at, _)| at);
        let markers = self.markers.iter().map(String::as_str);
        mask_fixture(raw.as_bytes(), markers, limit)
            .chars()
            .take(chars)
            .collect()
    }

    fn send(&mut self) {
        let text = self.mask(&self.text, TEXT_CHARS);
        let body = json!({"text":text.trim(),"asked":std::mem::take(&mut self.asked)});
        self.text.clear();
        self.due = None;
        // Detached: its words are nowhere else, so a turn that takes the
        // process back must not cancel the report.
        self.wake = Wake::Sent(tokio::spawn(deliver(
            self.hub.clone(),
            self.attempt.clone(),
            body,
        )));
    }

    /// Poll beside the parked pipe, and again after every `receive`. Write each
    /// returned frame to the process.
    pub fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Value> {
        if let Some(due) = &mut self.due
            && due.as_mut().poll(cx).is_ready()
        {
            self.send();
        }
        if let Wake::Sent(answer) = &mut self.wake
            && let Poll::Ready(woke) = Pin::new(answer).poll(cx)
        {
            self.wake = if matches!(woke, Ok(Some(false))) {
                self.until = None;
                Wake::Unheard
            } else {
                Wake::Settled
            };
        }
        if matches!(self.wake, Wake::Unheard)
            && let Some(ask) = self.held.pop_front()
        {
            return Poll::Ready(ask.reply(false));
        }
        Poll::Pending
    }

    /// The next turn has the process. A wake that has not gone never will:
    /// that turn is already here, and its reply starts with the same words.
    pub fn finish(self) -> Handoff {
        let text = self.mask(&self.text, TEXT_CHARS).trim().to_owned();
        let give = !matches!(self.wake, Wake::Unheard);
        Handoff {
            replies: self.held.into_iter().map(|ask| ask.reply(give)).collect(),
            text,
        }
    }
}

/// Whether the bot woke, or None when the hub refused or stayed out of reach.
async fn deliver(hub: Hub, attempt: String, body: Value) -> Option<bool> {
    let path = format!("attempts/{attempt}/late-reply");
    let key = format!("late-reply:{attempt}");
    for n in 0..TRIES {
        if n > 0 {
            sleep(EVERY).await;
        }
        match hub.post(&path, &body, &key).await {
            Ok(answer) => return answer["woke"].as_bool(),
            Err(error) if error.downcast_ref::<Refusal>().is_some_and(Refusal::retry) => {}
            Err(_) => return None,
        }
    }
    None
}
