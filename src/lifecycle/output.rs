//! Keep draining the same buffered pipe across turn boundaries. A pending
//! read belongs to Lines, so cancelling the idle poll preserves a split line.
use serde_json::Value;
use std::{
    collections::HashSet,
    future::poll_fn,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::Poll,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, Lines, Split},
    task::JoinHandle,
};

enum Activity {
    Codex(HashSet<String>),
    Acp(HashSet<String>),
    Quiet,
}

impl Activity {
    fn busy(&self) -> bool {
        match self {
            Self::Codex(open) | Self::Acp(open) => !open.is_empty(),
            Self::Quiet => false,
        }
    }

    fn observe(&mut self, line: &str) {
        // Skip the hot text-delta path. Escaped method names still need JSON decoding.
        let relevant = match self {
            Self::Codex(_) => line.contains("item/started") || line.contains("item/completed"),
            Self::Acp(_) => line.contains("tool_call"),
            Self::Quiet => return,
        };
        if !relevant && !line.contains('\\') {
            return;
        }
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match self {
            Self::Codex(open) => {
                let starting = match frame["method"].as_str() {
                    Some("item/started") => true,
                    Some("item/completed") => false,
                    _ => return,
                };
                let item = &frame["params"]["item"];
                match item["type"].as_str() {
                    Some("subAgentActivity") => {
                        let running = match item["kind"].as_str() {
                            Some("started") => true,
                            Some("completed" | "interrupted") => false,
                            _ => return,
                        };
                        if let Some(id) = item["agentThreadId"].as_str().filter(|s| !s.is_empty()) {
                            track(open, &format!("agent:{id}"), running);
                        }
                    }
                    Some(
                        "" | "agentMessage" | "userMessage" | "plan" | "hookPrompt" | "reasoning"
                        | "enteredReviewMode" | "exitedReviewMode" | "contextCompaction" | "sleep",
                    )
                    | None => {}
                    Some(_) => {
                        if let Some(id) = item["id"].as_str() {
                            track(open, id, starting);
                        }
                    }
                }
            }
            Self::Acp(open) if frame["method"] == "session/update" => {
                let update = &frame["params"]["update"];
                if !matches!(
                    update["sessionUpdate"].as_str(),
                    Some("tool_call" | "tool_call_update")
                ) {
                    return;
                }
                let Some(id) = update["toolCallId"].as_str() else {
                    return;
                };
                if matches!(update["status"].as_str(), Some("completed" | "failed")) {
                    open.remove(id);
                } else if matches!(
                    update["title"].as_str(),
                    Some("Run schedule" | "Running schedule")
                ) || (update["kind"] == "execute"
                    && update["rawInput"]["IsDaemon"] != true)
                {
                    track(open, id, true);
                }
            }
            _ => {}
        }
    }
}

fn track(open: &mut HashSet<String>, id: &str, running: bool) {
    if running && !id.is_empty() {
        open.insert(id.to_owned());
    } else {
        open.remove(id);
    }
}

enum Records<R> {
    Text(Lines<R>),
    Pi(Split<R>),
}

impl<R: AsyncBufRead + Unpin> Records<R> {
    fn poll_record(&mut self, cx: &mut std::task::Context<'_>) -> Poll<io::Result<Option<String>>> {
        match self {
            Self::Text(lines) => Pin::new(lines).poll_next_line(cx),
            Self::Pi(parts) => {
                let bytes = std::task::ready!(Pin::new(parts).poll_next_segment(cx))?;
                // Pi ignores malformed records. Preserve the boundary instead
                // of repairing the bytes and passing changed JSON to the host.
                Poll::Ready(Ok(
                    bytes.map(|record| String::from_utf8(record).unwrap_or_default())
                ))
            }
        }
    }
}

struct Pipe<R> {
    lines: Records<R>,
    activity: Activity,
}

struct Idle<R> {
    pipe: Arc<Mutex<Option<Pipe<R>>>>,
    task: JoinHandle<()>,
}

impl<R> Drop for Idle<R> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Active turns have exclusive access, with no queue between the child and
/// the adapter. Only a parked reader shares ownership with its next caller.
pub struct SessionOutput<R> {
    active: Option<Pipe<R>>,
    idle: Option<Idle<R>>,
}

impl<R: AsyncBufRead + Unpin + Send + 'static> SessionOutput<R> {
    pub fn new(lines: Lines<R>, runtime: &str) -> Self {
        let activity = match runtime {
            "codex" => Activity::Codex(HashSet::new()),
            "antigravity" | "agy" => Activity::Acp(HashSet::new()),
            _ => Activity::Quiet,
        };
        Self {
            active: Some(Pipe {
                lines: Records::Text(lines),
                activity,
            }),
            idle: None,
        }
    }

    pub(crate) fn pi(reader: R) -> Self {
        Self {
            active: Some(Pipe {
                lines: Records::Pi(reader.split(b'\n')),
                activity: Activity::Quiet,
            }),
            idle: None,
        }
    }

    pub fn open(&self) -> bool {
        self.idle
            .as_ref()
            .is_none_or(|idle| !idle.task.is_finished())
    }

    pub fn busy(&self) -> bool {
        if let Some(pipe) = &self.active {
            return pipe.activity.busy();
        }
        self.idle.as_ref().is_some_and(|idle| {
            idle.pipe
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|pipe| pipe.activity.busy())
        })
    }

    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.resume();
        let pipe = self.active.as_mut().expect("resumed pipe");
        let line = poll_fn(|cx| pipe.lines.poll_record(cx)).await?;
        if let Some(line) = &line {
            pipe.activity.observe(line);
        }
        Ok(line)
    }

    pub fn park(&mut self) {
        let Some(active) = self.active.take() else {
            return;
        };
        let pipe = Arc::new(Mutex::new(Some(active)));
        let reader = pipe.clone();
        let task = tokio::spawn(async move {
            loop {
                // Hold the lock for a single nonblocking poll. It is never
                // held while awaiting a newline, a wakeup or the next turn.
                let more = poll_fn(|cx| {
                    let mut slot = reader.lock().unwrap();
                    let Some(input) = slot.as_mut() else {
                        return Poll::Ready(false);
                    };
                    match input.lines.poll_record(cx) {
                        Poll::Ready(Ok(Some(line))) => {
                            input.activity.observe(&line);
                            Poll::Ready(true)
                        }
                        Poll::Ready(_) => Poll::Ready(false),
                        Poll::Pending => Poll::Pending,
                    }
                })
                .await;
                if !more {
                    break;
                }
                tokio::task::yield_now().await;
            }
        });
        self.idle = Some(Idle { pipe, task });
    }

    /// Reclaim the pipe synchronously before the next prompt can be sent.
    /// A queued idle poll then sees an empty slot, even before abort runs.
    pub fn resume(&mut self) {
        if let Some(idle) = self.idle.take() {
            self.active = idle.pipe.lock().unwrap().take();
        }
    }
}
