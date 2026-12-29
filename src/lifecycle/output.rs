//! Keep draining the same buffered pipe across turn boundaries. A pending
//! read belongs to Lines, so cancelling the idle poll preserves a split line.
use crate::providers::{Adapter, CodexPark, CodexPlan};
use crate::turn::late_reply::{Handoff, Late};
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::HashSet,
    future::poll_fn,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, Lines, Sink, Split, sink},
    task::JoinHandle,
    time::timeout,
};

const REPLY_WAIT: Duration = Duration::from_secs(5);

enum Activity {
    Codex(HashSet<String>, CodexPlan, Box<CodexPark>),
    Acp(HashSet<String>, Option<Box<Late>>),
    Claude,
    Pi,
    Quiet,
}

impl Activity {
    fn busy(&self) -> bool {
        match self {
            Self::Codex(open, ..) => !open.is_empty(),
            Self::Acp(open, late) => {
                !open.is_empty() || late.as_ref().is_some_and(|watch| watch.holding())
            }
            Self::Claude | Self::Pi | Self::Quiet => false,
        }
    }

    fn observe(&mut self, line: &str) {
        // Skip the hot text-delta path. These names can only hide behind an
        // escaped slash or code point, never the line breaks and quotes that
        // fill ordinary text.
        let relevant = match self {
            Self::Codex(..) => line.contains("item/started") || line.contains("item/completed"),
            Self::Acp(..) => line.contains("tool_call"),
            Self::Claude | Self::Pi | Self::Quiet => return,
        };
        if !relevant && !line.contains(r"\u") && !line.contains(r"\/") {
            return;
        }
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return;
        };
        self.track_notification(&frame);
    }

    fn track_notification(&mut self, frame: &Value) {
        if !frame["id"].is_null() {
            return;
        }
        match self {
            Self::Codex(open, ..) => {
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
            Self::Acp(open, _) if frame["method"] == "session/update" => {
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

    fn parked(&mut self, line: &str) -> Action {
        if matches!(self, Self::Quiet) {
            return Action::Ignore;
        }
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return Action::Ignore;
        };
        if let Self::Acp(_, Some(late)) = self
            && late.receive(&frame)
        {
            return Action::Ignore;
        }
        if matches!(self, Self::Pi) {
            return crate::providers::Adapter::pi_extension_reply(&frame)
                .map_or(Action::Ignore, Action::Reply);
        }
        if matches!(self, Self::Claude) {
            return match frame["type"].as_str() {
                Some("assistant" | "stream_event" | "user" | "result") => Action::Retire,
                _ => Action::Ignore,
            };
        }
        if let Self::Codex(open, _, park) = self {
            for completed in park.receive(&frame) {
                open.remove(&completed);
            }
        }
        let id = &frame["id"];
        if id.is_null() {
            if let Self::Codex(_, updates, _) = self
                && frame["method"] == "account/rateLimits/updated"
            {
                updates.observe(&frame["params"]["rateLimits"]);
                return Action::Ignore;
            }
            self.track_notification(&frame);
            return Action::Ignore;
        }
        let Some(method) = frame["method"].as_str() else {
            return Action::Ignore;
        };
        if !id.is_string() && !id.is_number() {
            return Action::Ignore;
        }

        // No attempt owns a parked child. Never send a grant or consult
        // the active turn's adapter, even when the session ID matches.
        let result = match (self, method) {
            (Self::Acp(..), "session/request_permission") => {
                json!({"outcome":{"outcome":"cancelled"}})
            }
            (Self::Acp(..), "elicitation/create" | "session/elicitation")
            | (Self::Codex(..), "mcpServer/elicitation/request") => json!({"action":"cancel"}),
            (Self::Codex(..), "item/permissions/requestApproval") => {
                json!({"permissions":{},"scope":"turn"})
            }
            (
                Self::Codex(..),
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval",
            ) => json!({"decision":"decline"}),
            (Self::Codex(..), "item/tool/requestUserInput") => json!({"answers":{}}),
            _ => {
                return Action::Reply(json!({"jsonrpc":"2.0","id":id,
                    "error":{"code":-32601,"message":"unsupported client request"}}));
            }
        };
        Action::Reply(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
}

enum Action {
    Ignore,
    Retire,
    Reply(Value),
}

fn track(open: &mut HashSet<String>, id: &str, running: bool) {
    if running && !id.is_empty() {
        open.insert(id.to_owned());
    } else {
        open.remove(id);
    }
}

/// Read only the frame type. The adapter decodes an accepted line in full.
fn pi_tool_frame(line: &str) -> bool {
    #[derive(Deserialize)]
    struct Frame<'a> {
        #[serde(borrow, rename = "type")]
        kind: Cow<'a, str>,
    }
    serde_json::from_str::<Frame<'_>>(line).is_ok_and(|frame| {
        matches!(
            frame.kind.as_ref(),
            "tool_execution_start" | "tool_execution_end"
        )
    })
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

struct Pipe<R, W> {
    lines: Records<R>,
    pending: Option<io::Result<Option<String>>>,
    activity: Activity,
    input: Option<W>,
}

enum Step<W> {
    Read,
    Stop,
    Write(W, Value),
}

impl<R: AsyncBufRead + Unpin, W> Pipe<R, W> {
    fn poll_record(&mut self, cx: &mut std::task::Context<'_>) -> Poll<io::Result<Option<String>>> {
        match self.pending.take() {
            Some(result) => Poll::Ready(result),
            None => self.lines.poll_record(cx),
        }
    }

    fn poll_idle(&mut self, cx: &mut std::task::Context<'_>, reclaim: bool) -> Poll<Step<W>> {
        if let Activity::Acp(_, Some(late)) = &mut self.activity
            && let Poll::Ready(frame) = late.poll(cx)
        {
            return Poll::Ready(match self.input.take() {
                Some(input) => Step::Write(input, frame),
                None => Step::Stop,
            });
        }
        let mut stopping = false;
        if let Activity::Codex(_, _, park) = &mut self.activity {
            if reclaim {
                park.drop_checks();
            }
            if let Poll::Ready(frame) = park.poll_write(cx) {
                return Poll::Ready(match self.input.take() {
                    Some(input) => Step::Write(input, frame),
                    None => Step::Stop,
                });
            }
            stopping = park.stopping();
        }
        let action = match self.poll_record(cx) {
            Poll::Ready(Ok(Some(line))) => self.activity.parked(&line),
            Poll::Ready(_) => Action::Retire,
            // Return the open pair only after all buffered frames are read
            // and no goal pause or interrupt still owns the writer.
            Poll::Pending if reclaim && !stopping => return Poll::Ready(Step::Stop),
            Poll::Pending => return Poll::Pending,
        };
        Poll::Ready(match action {
            Action::Ignore => Step::Read,
            Action::Retire => {
                self.input.take();
                Step::Stop
            }
            Action::Reply(frame) => match self.input.take() {
                Some(input) => Step::Write(input, frame),
                None => Step::Stop,
            },
        })
    }
}

struct Idle<R, W> {
    pipe: Arc<Mutex<Option<Pipe<R, W>>>>,
    task: JoinHandle<()>,
    reclaim: Option<tokio::sync::oneshot::Sender<()>>,
}

impl<R, W> Drop for Idle<R, W> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Active turns have exclusive access, with no queue between the child and
/// the adapter. Only a parked reader shares ownership with its next caller.
pub struct SessionOutput<R, W = Sink> {
    active: Option<Pipe<R, W>>,
    idle: Option<Idle<R, W>>,
}

impl<R: AsyncBufRead + Unpin + Send + 'static> SessionOutput<R> {
    pub fn new(lines: Lines<R>, runtime: &str) -> Self {
        Self::from_records(Records::Text(lines), runtime, sink())
    }
}

impl<R, W> SessionOutput<R, W>
where
    R: AsyncBufRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    pub fn with_input(reader: R, runtime: &str, input: W) -> Self {
        let lines = if runtime == "pi" {
            Records::Pi(reader.split(b'\n'))
        } else {
            Records::Text(reader.lines())
        };
        Self::from_records(lines, runtime, input)
    }

    fn from_records(lines: Records<R>, runtime: &str, input: W) -> Self {
        let activity = match runtime {
            "codex" => Activity::Codex(HashSet::new(), CodexPlan::default(), Box::default()),
            "antigravity" | "agy" => Activity::Acp(HashSet::new(), None),
            "claude" | "claude-code" => Activity::Claude,
            "pi" => Activity::Pi,
            _ => Activity::Quiet,
        };
        Self {
            active: Some(Pipe {
                lines,
                pending: None,
                activity,
                input: Some(input),
            }),
            idle: None,
        }
    }

    pub fn input(&mut self) -> Option<&mut W> {
        self.active.as_mut()?.input.as_mut()
    }

    pub fn close_input(&mut self) {
        self.resume();
        if let Some(pipe) = &mut self.active {
            pipe.input.take();
        }
    }

    pub fn open(&self) -> bool {
        match &self.idle {
            Some(idle) => !idle.task.is_finished(),
            None => self.active.as_ref().is_some_and(|p| p.input.is_some()),
        }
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

    /// Poll once. A partial line stays with this reader for the next poll.
    pub(crate) fn ready_line(&mut self) -> Option<io::Result<Option<String>>> {
        self.next_line().now_or_never()
    }

    /// Only take a complete, already readable Pi tool frame. Keep any
    /// other record (including EOF or error) for the next active or idle
    /// read. The split reader retains incomplete input across polls.
    pub(crate) fn ready_pi_tool(&mut self, remaining: usize) -> Option<String> {
        let pipe = self.active.as_mut()?;
        if !matches!(pipe.activity, Activity::Pi) {
            return None;
        }
        let record = poll_fn(|cx| pipe.poll_record(cx)).now_or_never()?;
        match record {
            Ok(Some(line)) if line.len() <= remaining && pi_tool_frame(&line) => {
                pipe.activity.observe(&line);
                Some(line)
            }
            other => {
                pipe.pending = Some(other);
                None
            }
        }
    }

    /// Only consume a reply to this turn's terminal check. Preserve any
    /// intervening notification, request or read error for its usual owner.
    pub(crate) async fn terminal_page(&mut self, id: &Value) -> Option<(String, Value)> {
        let pipe = self.active.as_mut()?;
        let record = poll_fn(|cx| pipe.poll_record(cx)).await;
        if let Ok(Some(line)) = &record
            && let Ok(mut frame) = serde_json::from_str::<Value>(line)
            && frame["id"] == *id
            && frame["method"].is_null()
        {
            let page = if frame["error"].is_null() {
                frame["result"].take()
            } else {
                Value::Null
            };
            return Some((line.clone(), page));
        }
        pipe.pending = Some(record);
        None
    }

    pub(crate) fn command_ended(&mut self, item: &str) {
        if let Some(pipe) = &mut self.active
            && let Activity::Codex(open, ..) = &mut pipe.activity
        {
            open.remove(item);
        }
    }

    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.resume();
        let pipe = self.active.as_mut().expect("resumed pipe");
        let line = poll_fn(|cx| pipe.poll_record(cx)).await?;
        if let Some(line) = &line {
            pipe.activity.observe(line);
        }
        Ok(line)
    }

    pub(crate) fn watch_late(&mut self, watch: Late) {
        if let Some(pipe) = &mut self.active
            && let Activity::Acp(_, late) = &mut pipe.activity
        {
            *late = Some(Box::new(watch));
        }
    }

    pub(crate) fn take_late(&mut self) -> Option<Handoff> {
        let Activity::Acp(_, late) = &mut self.active.as_mut()?.activity else {
            return None;
        };
        Some(late.take()?.finish())
    }

    pub fn park_with_adapter(&mut self, adapter: &mut Adapter) {
        if let Some(pipe) = &mut self.active
            && let Activity::Codex(_, _, park) = &mut pipe.activity
        {
            **park = adapter.park_codex();
        }
        self.park();
    }

    /// Request a transfer from the reader itself. A caller waiting for a
    /// reply never holds the keeper mutex. A stalled pipe is retired.
    pub async fn settle_codex(&mut self, adapter: &mut Adapter) -> bool {
        let Some(idle) = self.idle.as_mut() else {
            return self.open();
        };
        if let Some(tx) = idle.reclaim.take() {
            let _ = tx.send(());
        }
        let returned = matches!(timeout(REPLY_WAIT * 3, &mut idle.task).await, Ok(Ok(())));
        self.resume_with_adapter(adapter);
        if !returned {
            self.close_input();
        }
        self.open()
    }

    pub fn park(&mut self) {
        let Some(active) = self.active.take() else {
            return;
        };
        let pipe = Arc::new(Mutex::new(Some(active)));
        let reader = pipe.clone();
        let (reclaim, mut requested) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut returning = false;
            loop {
                // Hold the lock for a single nonblocking poll. It is never
                // held while awaiting a newline, a wakeup or the next turn.
                let step = poll_fn(|cx| {
                    if !returning && Pin::new(&mut requested).poll(cx).is_ready() {
                        returning = true;
                    }
                    let mut slot = reader.lock().unwrap();
                    match slot.as_mut() {
                        Some(pipe) => pipe.poll_idle(cx, returning),
                        None => Poll::Ready(Step::Stop),
                    }
                })
                .await;
                match step {
                    Step::Read => {}
                    Step::Stop => break,
                    Step::Write(mut input, frame) => {
                        // Taking the writer marks the pipe unfit for reuse until
                        // the full line has been sent. Reclaim can interrupt a
                        // blocked write without ever appending a new prompt.
                        let line = format!("{frame}\n");
                        let sent = timeout(REPLY_WAIT, input.write_all(line.as_bytes())).await;
                        if !matches!(sent, Ok(Ok(()))) {
                            break;
                        }
                        let mut slot = reader.lock().unwrap();
                        let Some(pipe) = slot.as_mut() else {
                            break;
                        };
                        pipe.input = Some(input);
                    }
                }
                tokio::task::yield_now().await;
            }
        });
        self.idle = Some(Idle {
            pipe,
            task,
            reclaim: Some(reclaim),
        });
    }

    /// Reclaim the pipe synchronously before the next prompt can be sent.
    /// A queued idle poll then sees an empty slot, even before abort runs.
    pub fn resume(&mut self) {
        if let Some(idle) = self.idle.take() {
            self.active = idle.pipe.lock().unwrap().take();
        }
    }

    /// Reclaim the reader before merging any parked plan changes. No parked
    /// reading counts as delivered to the incoming attempt.
    pub(crate) fn resume_with_adapter(&mut self, adapter: &mut Adapter) {
        self.resume();
        if let Some(pipe) = &mut self.active
            && let Activity::Codex(_, updates, park) = &mut pipe.activity
        {
            if park.stopping() {
                pipe.input.take();
            }
            park.drop_checks();
            adapter.resume_codex(*std::mem::take(park));
            adapter.absorb_parked_limits(std::mem::take(updates));
        }
    }
}

#[cfg(test)]
mod ready_tests {
    use super::*;
    use tokio::io::{BufReader, duplex};

    #[test]
    fn escaped_names_are_observed_like_plain_ones() {
        let observe = |mut activity: Activity, lines: &[&str]| {
            for line in lines {
                activity.observe(line);
            }
            activity.busy()
        };
        let codex = || Activity::Codex(HashSet::new(), CodexPlan::default(), Box::default());
        let acp = || Activity::Acp(HashSet::new(), None);
        let item = r#""params":{"item":{"type":"commandExecution","id":"c"}}}"#;
        let ended = format!(r#"{{"method":"item\/completed",{item}"#);
        for name in ["item/started", r"item\/started", r"\u0069tem\u002fstarted"] {
            let started = format!(r#"{{"method":"{name}",{item}"#);
            assert!(observe(codex(), &[&started]), "{name}");
            assert!(!observe(codex(), &[&started, &ended]), "{name}");
        }
        for name in ["tool_call", r"tool\u005fcall"] {
            let line = format!(
                r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"{name}","toolCallId":"t","kind":"execute"}}}}}}"#
            );
            assert!(observe(acp(), &[&line]), "{name}");
        }
        // Text can quote a name without being one.
        let text =
            r#"{"method":"item/agentMessage/delta","params":{"delta":"\"item/started\"\n"}}"#;
        assert!(!observe(codex(), &[text]));
    }

    #[test]
    fn only_whole_tool_frames_are_ready() {
        for line in [
            r#"{"type":"tool_execution_start","result":{"type":"text"}}"#,
            r#"{"id":[1,{}],"type":"tool_execution\u005fend"}"#,
        ] {
            assert!(pi_tool_frame(line), "{line}");
        }
        for line in [
            "",
            "message",
            r#"{"type":"message_end"}"#,
            r#"{"type":1}"#,
            r#"{"result":{"type":"tool_execution_end"}}"#,
            r#"{"type":"tool_execution_end""#,
        ] {
            assert!(!pi_tool_frame(line), "{line}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ready_tool_drain_keeps_boundaries_and_never_waits_for_an_end() -> io::Result<()> {
        let (mut child, pipe) = duplex(1024);
        let mut reader = SessionOutput::with_input(BufReader::new(pipe), "pi", sink());
        let start = r#"{"type":"tool_execution_start"}"#;
        let end = r#"{"type":"tool_execution_end"}"#;
        let before = tokio::time::Instant::now();
        child
            .write_all(format!("{start}\n{end}\nmessage\n{start}\n{{\"type\":").as_bytes())
            .await?;
        assert!(reader.ready_pi_tool(3).is_none());
        assert_eq!(reader.ready_pi_tool(256).as_deref(), Some(start));
        assert_eq!(reader.ready_pi_tool(256).as_deref(), Some(end));
        assert!(reader.ready_pi_tool(256).is_none());
        assert_eq!(reader.next_line().await?.as_deref(), Some("message"));
        assert_eq!(reader.ready_pi_tool(256).as_deref(), Some(start));
        assert!(reader.ready_pi_tool(256).is_none());
        assert_eq!(tokio::time::Instant::now(), before);
        tokio::time::advance(Duration::from_millis(200)).await;
        child.write_all(b"\"tool_execution_end\"}\n").await?;
        assert_eq!(reader.next_line().await?.as_deref(), Some(end));
        drop(child);
        assert!(reader.ready_pi_tool(256).is_none());
        assert!(reader.next_line().await?.is_none());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_terminal_check_leaves_interleaved_and_partial_frames_intact() -> io::Result<()> {
        let (mut child, pipe) = duplex(1024);
        let mut reader = SessionOutput::with_input(BufReader::new(pipe), "codex", sink());
        let check = json!("settle:one");
        let frame = r#"{"method":"turn/started","params":{"turn":{"id":"b"}}}"#;
        child.write_all(format!("{frame}\n").as_bytes()).await?;
        assert!(reader.terminal_page(&check).await.is_none());
        assert_eq!(reader.next_line().await?.as_deref(), Some(frame));
        child.write_all(b"{\"id\":\"settle:").await?;
        assert!(
            timeout(Duration::from_secs(10), reader.terminal_page(&check))
                .await
                .is_err()
        );
        child
            .write_all(b"two\",\"result\":{\"data\":[]}}\n")
            .await?;
        assert!(reader.terminal_page(&check).await.is_none());
        let (_, answer) = reader.terminal_page(&json!("settle:two")).await.unwrap();
        assert_eq!(answer, json!({"data":[]}));
        drop(child);
        assert!(reader.terminal_page(&check).await.is_none());
        assert!(reader.next_line().await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_different_provider_keeps_its_own_protocol() -> io::Result<()> {
        let (mut child, pipe) = duplex(128);
        let mut reader = SessionOutput::with_input(BufReader::new(pipe), "claude", sink());
        let frame = r#"{"type":"tool_execution_start"}"#;
        child.write_all(format!("{frame}\n").as_bytes()).await?;
        assert!(reader.ready_pi_tool(256).is_none());
        assert_eq!(reader.next_line().await?.as_deref(), Some(frame));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn ready_drain_stops_at_a_partial_frame_without_advancing_time() -> io::Result<()> {
        for runtime in ["codex", "pi"] {
            let (mut child, pipe) = duplex(128);
            let mut reader = SessionOutput::with_input(BufReader::new(pipe), runtime, sink());
            child.write_all(b"a\nb\nc\nd\npar").await?;
            let start = tokio::time::Instant::now();
            assert_eq!(reader.next_line().await?.as_deref(), Some("a"));
            for word in ["b", "c", "d"] {
                assert_eq!(reader.ready_line().unwrap()?.as_deref(), Some(word));
            }
            assert!(reader.ready_line().is_none());
            assert_eq!(tokio::time::Instant::now(), start);
            tokio::time::advance(Duration::from_millis(10)).await;
            child.write_all(b"tial\n").await?;
            assert_eq!(reader.next_line().await?.as_deref(), Some("partial"));
        }
        Ok(())
    }
}
