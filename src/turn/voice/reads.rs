//! When a resident call reads its inputs, and how it asks the hub.
//!
//! The deadline is derived from the last read whenever the call waits. A call
//! therefore follows the hint channel as it is now, including a stream which
//! went quiet or came back after that read was answered.
use super::*;

/// One retry covers a hub restart. A longer outage ends the call as before.
const RETRIES: u32 = 1;

pub(super) struct Reads {
    integrations: Integrations,
    wake: Arc<Notify>,
    last: Option<Instant>,
}

impl Reads {
    pub(super) fn new(integrations: &Integrations, wake: Arc<Notify>) -> Self {
        Self {
            integrations: integrations.clone(),
            wake,
            last: None,
        }
    }

    /// Return on a hint, a change of the hint channel or the current deadline.
    /// Dropping an unfinished wait keeps both the deadline and a stored hint.
    pub(super) async fn due(&self) {
        let Some(last) = self.last else {
            return;
        };
        tokio::select! {
            _ = self.wake.notified() => (),
            _ = sleep_until(last + self.integrations.voice_interval()) => (),
        }
    }

    pub(super) fn began(&mut self) -> Instant {
        *self.last.insert(Instant::now())
    }

    /// Make the next read due immediately.
    pub(super) fn refresh(&mut self) {
        self.last = None;
    }
}

/// Both tries carry one key, so an answer lost with the connection is safe to
/// ask for again. A refusal such as a stale lease is final.
pub(super) async fn poll(hub: &Hub, id: &str, phase: &str) -> Result<Value> {
    let key = format!("voice-input:{}", uuid::Uuid::new_v4());
    let path = format!("attempts/{}/inputs", segment(id)?);
    let mut tries = 0;
    loop {
        let request = hub
            .request(&path, Some((&json!({}), &key)))?
            .query(&[("voice", phase)]);
        match Hub::response(request).await {
            Ok(mut answer) => return Ok(answer["call_voice"].take()),
            Err(error)
                if tries < RETRIES
                    && error
                        .downcast_ref::<Refusal>()
                        .is_some_and(|r| r.retry() && !r.lost()) =>
            {
                let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) * 200 / 255;
                sleep(Duration::from_millis(1000 + jitter)).await;
                tries += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::notices::Notices;

    const FAST: Duration = Duration::from_millis(400);
    const BACKUP: Duration = Duration::from_secs(3);

    struct Line {
        _root: tempfile::TempDir,
        integrations: Integrations,
        reads: Reads,
        _subscription: Box<dyn std::any::Any>,
    }

    impl Line {
        fn new() -> Result<Self> {
            let root = tempfile::tempdir()?;
            let integrations = Integrations::new(Hub::new("http://127.0.0.1:10878")?, root.path())?;
            let (wake, subscription) = integrations.voice_listener("attempt", "call");
            Ok(Self {
                reads: Reads::new(&integrations, wake),
                _root: root,
                integrations,
                _subscription: Box::new(subscription),
            })
        }

        fn offer(&self, taken: bool) {
            let names = if taken {
                json!(["voice_inputs_v1"])
            } else {
                json!([])
            };
            self.integrations.accepted_offers(&names);
        }

        /// The same two calls the supervisor makes for a ready frame.
        async fn ready(&self, release: &str) -> Result<()> {
            self.integrations.stream_ready(&json!(release));
            let frame = format!("event: ready\ndata: {{\"seq\":1,\"release\":\"{release}\"}}\n\n");
            self.frame(&frame).await
        }

        async fn frame(&self, frame: &str) -> Result<()> {
            for notice in Notices::default().feed(frame.as_bytes())? {
                self.integrations.notice(&notice).await?;
            }
            Ok(())
        }

        async fn next(&mut self) -> Duration {
            let start = Instant::now();
            self.reads.due().await;
            self.reads.began();
            start.elapsed()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reads_slow_down_only_while_hints_can_arrive() -> Result<()> {
        let mut line = Line::new()?;
        assert_eq!(line.next().await, Duration::ZERO);
        assert_eq!(line.next().await, FAST);
        line.ready("one").await?;
        assert_eq!(line.next().await, Duration::ZERO);
        assert_eq!(line.next().await, FAST);

        line.offer(true);
        assert_eq!(line.next().await, BACKUP);
        tokio::time::advance(Duration::from_secs(25)).await;
        assert_eq!(line.next().await, Duration::ZERO);
        assert_eq!(line.next().await, FAST);
        line.integrations.heard();
        assert_eq!(line.next().await, BACKUP);

        let other = line.integrations.clone();
        let refusal = tokio::spawn(async move {
            sleep(Duration::from_millis(100)).await;
            other.accepted_offers(&json!([]));
        });
        assert_eq!(line.next().await, Duration::from_millis(100));
        refusal.await?;
        assert_eq!(line.next().await, FAST);

        line.offer(true);
        line.ready("two").await?;
        assert_eq!(line.next().await, Duration::ZERO);
        assert_eq!(line.next().await, FAST);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_drop_and_a_reconnect_each_cause_one_immediate_read() -> Result<()> {
        let mut line = Line::new()?;
        line.offer(true);
        line.ready("one").await?;
        assert_eq!(line.next().await, Duration::ZERO);
        // The ready wake was stored while no wait was in progress.
        assert_eq!(line.next().await, Duration::ZERO);
        let other = line.integrations.clone();
        let drop = tokio::spawn(async move {
            sleep(Duration::from_millis(100)).await;
            other.disconnected();
        });
        assert_eq!(line.next().await, Duration::from_millis(100));
        drop.await?;
        assert_eq!(line.next().await, FAST);
        // Failed reconnects report again. Only the loss itself wakes a call.
        line.integrations.disconnected();
        assert_eq!(line.next().await, FAST);
        line.ready("one").await?;
        assert_eq!(line.next().await, Duration::ZERO);
        assert_eq!(line.next().await, BACKUP);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn an_abandoned_wait_keeps_its_deadline_and_follows_the_channel() -> Result<()> {
        let mut line = Line::new()?;
        line.offer(true);
        line.integrations.stream_ready(&json!("one"));
        assert_eq!(line.next().await, Duration::ZERO);
        // Provider output repeatedly cancels a wait inside the call loop.
        for _ in 0..4 {
            let slice = Duration::from_millis(500);
            assert!(tokio::time::timeout(slice, line.reads.due()).await.is_err());
        }
        assert_eq!(line.next().await, Duration::from_secs(1));

        // The stream turns 25 seconds quiet between two waits of one read.
        tokio::time::advance(Duration::from_secs(21)).await;
        line.reads.began();
        let slice = Duration::from_millis(1500);
        assert!(tokio::time::timeout(slice, line.reads.due()).await.is_err());
        assert_eq!(line.next().await, Duration::ZERO);
        line.reads.refresh();
        assert_eq!(line.next().await, Duration::ZERO);
        Ok(())
    }
}
