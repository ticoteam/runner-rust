//! Resident synthetic calls share the normal child, lease and upload journal.
//! Only participant replies are visible. A primer and its response stay private.
use super::*;
use crate::integrations::Voice;

mod resume;

pub(super) struct Call<'a> {
    attempt: &'a Value,
    key: &'a str,
    checkpoint: Option<resume::Checkpoint>,
}

pub(super) fn unavailable(attempt: &Value, settings: &Value, account: &Lease) -> bool {
    let call = Call::from_attempt(attempt).is_some();
    let supported = matches!(
        settings["runtime"].as_str(),
        Some("codex" | "claude" | "claude-code")
    );
    (call && !supported)
        || ((call || attempt["config"]["voice_requires_subscription"] == true)
            && account.subscription.is_none())
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

impl<'a> Call<'a> {
    pub(super) fn from_attempt(attempt: &'a Value) -> Option<Self> {
        let message = &attempt["message"];
        if message["sender_id"] != "keeper" {
            return None;
        }
        let key = message["refs"]["live_meeting"]["voice_call"].as_str()?;
        Some(Self {
            attempt,
            key,
            checkpoint: None,
        })
    }

    pub(super) fn primer(&self, claude: bool) -> String {
        let body = text(&self.attempt["message"]["body"]);
        let header = text(&self.attempt["run_header"]).trim();
        Self::instructions(body, header, claude)
    }

    fn instructions(body: &str, header: &str, claude: bool) -> String {
        let mut prompt = String::new();
        let brevity = "answer in one or two short spoken sentences";
        if !claude && !body.to_ascii_lowercase().contains(brevity) {
            prompt.push_str(&format!("For call replies, {brevity}.\n"));
        }
        if header.is_empty() {
            prompt.push_str(body);
        } else {
            let mut paragraphs = body.rsplitn(2, "\n\n");
            let warm_up = paragraphs.next().unwrap_or_default();
            if let Some(context) = paragraphs.next() {
                prompt.push_str(context.trim_end());
                prompt.push_str("\n\n");
            }
            prompt.push_str(header);
            prompt.push_str("\n\n");
            prompt.push_str(warm_up);
        }
        prompt
    }

    pub(super) async fn run(
        self,
        engine: &Engine,
        worker: &mut Worker,
        stream: &Stream,
        control: &mut watch::Receiver<Control>,
        request: (&str, Vec<Effect>),
        report: &mut Report,
    ) -> Result<()> {
        let (id, opening) = request;
        let (wake, _registration) = engine.integrations.voice_listener(id, self.key);
        let meeting = &self.attempt["message"]["refs"]["live_meeting"];
        let mut conversation = Conversation {
            engine,
            id,
            stream,
            report,
            transcript: if worker.adapter.voice_resumed() {
                Voice::default()
            } else {
                Voice::with_stamp(meeting["notes_stamp"].as_str())
            },
            question: None,
            checkpoint: self.checkpoint.as_ref(),
            warmed: worker.adapter.voice_resumed(),
            priming: false,
        };
        let result = conversation
            .listen(worker, control, &wake, opening, &self)
            .await;
        conversation.transcript.close();
        match result {
            Err(error)
                if error.is::<LeaseLost>()
                    || error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) =>
            {
                return Err(LeaseLost.into());
            }
            Err(_) => {
                report.outcome = "failed";
                report.error = json!("Voice session ended unexpectedly");
            }
            Ok(End::Closed) => {
                if let Some(checkpoint) = &self.checkpoint {
                    checkpoint.close()?;
                }
                report.outcome = "completed";
            }
            Ok(End::Retry) => {
                report.outcome = "interrupted";
                report.yielded = true;
            }
            Ok(End::Stopped) => report.outcome = "interrupted",
        }
        if *control.borrow() != Control::Run {
            report.outcome = "interrupted";
            report.yielded = false;
            if let Control::Stop(reason) = &*control.borrow() {
                report.error = json!(reason);
            }
        }
        Ok(())
    }
}

enum End {
    Closed,
    Retry,
    Stopped,
}

struct Question {
    key: String,
    sent: Instant,
    poll_ms: u128,
    first_frame: Option<u128>,
    first_text: Option<u128>,
    answer: String,
    model: String,
}

impl Question {
    fn observe(&mut self, spoken: bool) {
        let elapsed = self.sent.elapsed().as_millis();
        self.first_frame.get_or_insert(elapsed);
        if spoken {
            self.first_text.get_or_insert(elapsed);
        }
    }
}

struct Conversation<'a> {
    engine: &'a Engine,
    id: &'a str,
    stream: &'a Stream,
    report: &'a mut Report,
    transcript: Voice,
    question: Option<Question>,
    checkpoint: Option<&'a resume::Checkpoint>,
    warmed: bool,
    priming: bool,
}

async fn poll(hub: &Hub, id: &str, phase: &str) -> Result<Value> {
    let key = format!("voice-input:{}", uuid::Uuid::new_v4());
    let request = hub
        .request(&format!("attempts/{id}/inputs"), Some((&json!({}), &key)))?
        .query(&[("voice", phase)]);
    let mut response = Hub::response(request).await?;
    Ok(response["call_voice"].take())
}

fn closed(state: &Value) -> bool {
    state.is_null() || state["closed"] == true
}

impl Conversation<'_> {
    async fn listen(
        &mut self,
        worker: &mut Worker,
        control: &mut watch::Receiver<Control>,
        wake: &Notify,
        opening: Vec<Effect>,
        call: &Call<'_>,
    ) -> Result<End> {
        let hub = &self.engine.hub;
        let id = self.id;
        let mut began = Instant::now();
        let replacing = !self.warmed && self.checkpoint.is_some_and(|c| c.replacing);
        let state = tokio::select! {
            biased;
            _ = control.wait_for(|v| *v != Control::Run) => return Ok(End::Stopped),
            result = poll(hub, id, if replacing { "restart" } else { "busy" }) => result?,
        };
        if closed(&state) {
            return Ok(End::Closed);
        }
        self.apply(worker, opening).await?;
        if !worker.claude && !self.warmed {
            let primer = if replacing {
                let fresh = text(&state["primer"]);
                ensure!(!fresh.trim().is_empty(), "missing fresh primer");
                self.transcript = Voice::with_stamp(state["notes_stamp"].as_str());
                Call::instructions(fresh, "", false)
            } else {
                call.primer(false)
            };
            self.priming = true;
            let effects = worker.adapter.begin(&primer);
            self.apply(worker, effects).await?;
        }
        let mut seen = HashSet::new();
        let mut next = if self.warmed {
            Instant::now()
        } else {
            began + self.engine.integrations.voice_interval()
        };
        let mut reading = None;
        let mut busy = true;
        let mut start_deadline = Instant::now() + Duration::from_secs(10);

        loop {
            // A slow hub read must not stall the provider pipe. Only the ready
            // phase admits a new question, even if a busy poll finishes late.
            tokio::select! {
                // Drop the watch read guard before cancelling the child.
                _ = async { let _=control.wait_for(|v| *v != Control::Run).await; } => {
                    let _ = self.cancel(worker).await;
                    return Ok(End::Stopped);
                }
                _ = sleep_until(start_deadline), if worker.adapter.active() && worker.adapter.turn_id().is_none() => {
                    ensure!(self.warmed, "missing voice turn acknowledgement");
                    return Ok(End::Retry);
                }
                result = worker.output.next_line() => {
                    let Some(line) = result? else {
                        if !worker.claude {
                            self.stream.append("error", json!({"process_exit":true,"error":"Voice child exited"})).await?;
                        }
                        ensure!(self.warmed, "resident child exited");
                        return Ok(End::Retry);
                    };
                    let active = worker.adapter.active();
                    if worker.claude && let Some(q) = self.question.as_mut() {
                        let frame: Value = serde_json::from_str(&line)?;
                        if frame["parent_tool_use_id"].is_null() {
                            if frame["type"] == "assistant" {
                                q.model = text(&frame["message"]["model"]).to_owned();
                            }
                            if frame["event"]["type"] == "content_block_stop" && self.transcript.needs_space() {
                                self.transcript.delta(&q.key, " ")?;
                                self.stream.append("delta", json!({"voice_turn":q.key,"text":" "})).await?;
                            }
                        }
                    }
                    let effects = worker.line(&self.engine.store, id, &line);
                    self.apply(worker, effects).await?;
                    if active && !worker.adapter.active() {
                        next = Instant::now();
                    }
                }
                _ = async { tokio::select! { _ = wake.notified() => (), _ = sleep_until(next) => () } }, if reading.is_none() => {
                    busy = worker.adapter.active();
                    began = Instant::now();
                    reading = Some(Box::pin(poll(hub, id, if busy { "busy" } else { "ready" })));
                }
                result = async { reading.as_mut().unwrap().await }, if reading.is_some() => {
                    reading = None;
                    let state = result?;
                    if closed(&state) {
                        let _ = self.cancel(worker).await;
                        return Ok(End::Closed);
                    }
                    next = began + self.engine.integrations.voice_interval();
                    let turn = &state["turn"];
                    let key = text(&turn["id"]);
                    if busy {
                        if self.question.as_ref().is_some_and(|q| q.key != key)
                            && let Err(error) = self.cancel(worker).await
                        {
                            if self.warmed && !error.is::<LeaseLost>() && !error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) {
                                return Ok(End::Retry);
                            }
                            return Err(error);
                        }
                        if !worker.adapter.active() {
                            next = Instant::now();
                        }
                        continue;
                    }
                    if key.is_empty() || !seen.insert(key.to_owned()) {
                        continue;
                    }
                    let prompt = self.transcript.question(key, text(&turn["text"]), text(&turn["notes"]))?;
                    let sent = Instant::now();
                    self.question = Some(Question {
                        key: key.to_owned(),
                        sent,
                        poll_ms: began.elapsed().as_millis(),
                        first_frame: None,
                        first_text: None,
                        answer: String::new(),
                        model: String::new(),
                    });
                    start_deadline = sent + Duration::from_secs(10);
                    let effects = worker.adapter.begin(&prompt);
                    self.apply(worker, effects).await?;
                }
            }
        }
    }

    async fn cancel(&mut self, worker: &mut Worker) -> Result<()> {
        self.priming = false;
        self.question.take();
        self.transcript.interrupt();
        if !worker.adapter.active() {
            return Ok(());
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            let effects = worker.adapter.interrupt();
            self.apply(worker, effects).await?;
            while worker.adapter.active() {
                let line = worker
                    .output
                    .next_line()
                    .await?
                    .context("voice child closed")?;
                let effects = worker.line(&self.engine.store, self.id, &line);
                self.apply(worker, effects).await?;
            }
            Ok(())
        })
        .await?
    }

    async fn apply(&mut self, worker: &mut Worker, effects: Vec<Effect>) -> Result<()> {
        for effect in effects {
            let Effect::Event(event) = effect else {
                worker
                    .apply(
                        vec![effect],
                        self.stream,
                        self.report,
                        &self.engine.store,
                        self.id,
                    )
                    .await?;
                continue;
            };
            if let Some(account) = &self.report.account {
                account.try_record(&event)?;
            }
            let kind = text(&event["kind"]);
            match kind {
                "turn_failed" => anyhow::bail!("voice provider failure"),
                "turn_completed" => {
                    if std::mem::take(&mut self.priming) {
                        ensure!(event["status"] == "completed", "voice primer interrupted");
                        let thread = worker.adapter.thread_id().context("missing voice thread")?;
                        self.checkpoint
                            .context("missing call binding")?
                            .warm(thread)?;
                        self.warmed = true;
                        continue;
                    }
                    self.finish(worker.claude, event["status"] == "interrupted")
                        .await?;
                }
                "tokens" => {
                    self.report.meter.record(&event);
                    let total = |before: Option<u64>, value: &Value| {
                        let n = value.as_u64()?;
                        Some(if worker.claude {
                            before.unwrap_or_default().saturating_add(n)
                        } else {
                            n
                        })
                    };
                    self.report.tokens_in =
                        total(self.report.tokens_in, &event["input"]).or(self.report.tokens_in);
                    self.report.tokens_out =
                        total(self.report.tokens_out, &event["output"]).or(self.report.tokens_out);
                }
                _ => {
                    let Some(q) = self.question.as_mut() else {
                        continue;
                    };
                    let value = text(&event["text"]);
                    let audible = kind == "delta" && event["delta_kind"] != "thought";
                    q.observe((audible || kind == "message") && !value.is_empty());
                    let piece = if audible && !value.is_empty() {
                        value
                    } else if kind == "message" {
                        q.answer = value.to_owned();
                        if worker.claude || !self.transcript.needs_space() {
                            continue;
                        }
                        " "
                    } else {
                        continue;
                    };
                    self.transcript.delta(&q.key, piece)?;
                    if !self.report.text_seen {
                        self.report.text_seen = true;
                        flight::mark(&self.engine.store, self.id, "first_output");
                        flight::mark(&self.engine.store, self.id, "first_text");
                    }
                    self.stream
                        .append("delta", json!({"voice_turn":q.key,"text":piece}))
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn finish(&mut self, claude: bool, interrupted: bool) -> Result<()> {
        let Some(q) = self.question.take() else {
            return Ok(());
        };
        let answer = self.transcript.answer(&q.key, &q.answer)?;
        let mut body = json!({
            "voice_turn":q.key, "final":true, "text": if interrupted { "" } else { &answer },
            "timing":{"poll_ms":q.poll_ms,"first_frame_ms":q.first_frame,"first_text_ms":q.first_text}
        });
        if claude {
            body["model"] = json!(q.model);
        }
        self.stream.append("message", body).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn only_keeper_primes_and_header_precedes_the_last_instruction() -> Result<()> {
        let mut attempt = json!({
            "message":{"sender_id":"keeper","refs":{"live_meeting":{"voice_call":"demo"}},
                "body":"Context\n\nWarm up"},
            "run_header":" Header "
        });
        let call = Call::from_attempt(&attempt).unwrap();
        assert_eq!(call.primer(true), "Context\n\nHeader\n\nWarm up");
        let codex = call.primer(false);
        assert!(codex.contains("one or two short spoken sentences"));
        assert!(codex.ends_with("Context\n\nHeader\n\nWarm up"));
        attempt["message"]["body"] = json!("Warm up");
        assert_eq!(
            Call::from_attempt(&attempt).unwrap().primer(true),
            "Header\n\nWarm up"
        );
        attempt["message"]["sender_id"] = json!("participant");
        assert!(Call::from_attempt(&attempt).is_none());

        let stamp = format!("{:x}", Sha256::digest(b"agenda"));
        let mut transcript = Voice::with_stamp(Some(&stamp));
        assert_eq!(
            transcript.question("a", "ask", "agenda")?,
            "Participant utterance:\nask"
        );
        transcript.delta("a", "First.")?;
        assert!(transcript.needs_space());
        transcript.delta("a", " ")?;
        assert!(!transcript.needs_space());
        transcript.delta("a", "Second.")?;
        assert_eq!(transcript.answer("a", "Second.")?, "First. Second.");
        assert!(
            transcript
                .question("b", "ask", "updated")?
                .contains("updated")
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn voice_notice_is_scoped_and_unregisters_on_drop() -> Result<()> {
        use crate::delivery::notices::Notices;
        let root = tempfile::tempdir()?;
        let integrations = Integrations::new(Hub::new("http://127.0.0.1:10878")?, root.path())?;
        let (first, subscription) = integrations.voice_listener("demo", "call");
        let (other, _other) = integrations.voice_listener("demo", "different");
        let mut events = Notices::default();
        let hint = events.feed(b"event: runner\ndata: {\"kind\":\"voice_inputs\",\"attempt_id\":\"demo\",\"call_id\":\"call\"}\n\n")?.remove(0);
        integrations.notice(&hint).await?;
        let wait = Duration::from_millis(1);
        tokio::time::timeout(wait, first.notified()).await?;
        assert!(tokio::time::timeout(wait, other.notified()).await.is_err());
        drop(subscription);
        integrations.notice(&hint).await?;
        assert!(tokio::time::timeout(wait, first.notified()).await.is_err());
        Ok(())
    }
}
