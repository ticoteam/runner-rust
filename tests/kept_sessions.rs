use runner_rust::lifecycle::{Keeper, KeptSession, Phase, SessionOutput};
use serde_json::{Value, json};
use std::{cell::Cell, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    time::{advance, timeout},
};

#[derive(Debug)]
struct Child {
    id: String,
    running: Cell<bool>,
    exited: Cell<bool>,
    idle: bool,
}

impl Child {
    fn new(id: &str, running: bool) -> Self {
        Self {
            id: id.to_owned(),
            running: Cell::new(running),
            exited: Cell::new(false),
            idle: false,
        }
    }
}

impl KeptSession for Child {
    fn last_attempt(&self) -> &str {
        &self.id
    }
    fn alive(&mut self) -> bool {
        !self.exited.get()
    }
    fn busy(&self) -> bool {
        self.running.get()
    }
    fn park_output(&mut self) {
        assert!(!self.idle);
        self.idle = true;
    }
    fn resume_output(&mut self) {
        assert!(self.idle);
        self.idle = false;
    }
}

#[test]
fn only_current_parked_attempts_can_be_ended() {
    let mut pool = Keeper::default();
    let old = pool
        .keep("lane", Child::new("z", true), Phase::Ended, false)
        .unwrap();
    for (lane, busy) in [("a", true), ("b", false)] {
        pool.keep(lane, Child::new(lane, busy), Phase::Ended, false)
            .unwrap();
    }
    assert_eq!(pool.working(), ["a", "z"]);
    let mut child = pool.resume("lane").unwrap();
    assert_eq!(pool.working(), ["a"]);
    assert_eq!(pool.end_kept(&["z".into()]), 0);
    child.id = "new".into();
    let latest = pool.keep("lane", child, Phase::Ended, false).unwrap();
    assert!(pool.resolve(old, true).is_none());
    assert_eq!(pool.end_kept(&["z".into(), "a".into(), "a".into()]), 1);
    assert_eq!(pool.working(), ["new"]);
    pool.peek("lane").unwrap().running.set(false);
    assert!(pool.working().is_empty());
    assert_eq!(pool.end_kept(&["new".into()]), 1);
    assert!(pool.resolve(latest, true).is_none());
    assert!(pool.resume("b").is_some());
    assert!(pool.is_empty());
}

#[test]
fn refused_handoffs_leave_the_parked_generation_intact() {
    let mut pool = Keeper::default();
    let ticket = pool
        .keep("lane", Child::new("good", true), Phase::Ended, false)
        .unwrap();
    for (phase, lost) in [
        (Phase::Running, false),
        (Phase::Interrupted, false),
        (Phase::Ended, true),
    ] {
        let returned = pool
            .keep("lane", Child::new("bad", true), phase, lost)
            .unwrap_err();
        assert!(!returned.idle);
    }
    assert_eq!(pool.resolve(ticket, true).unwrap().id, "good");
    assert!(pool.is_empty());
}

#[tokio::test(start_paused = true)]
async fn expiry_applies_without_a_heartbeat_and_pin_renewal_is_bounded() {
    let mut pool = Keeper::default();
    for (lane, busy) in [("quiet", false), ("short", true), ("long", true)] {
        pool.keep(lane, Child::new(lane, busy), Phase::Ended, false)
            .unwrap();
    }
    advance(Duration::from_secs(119)).await;
    assert_eq!(pool.working(), ["long", "short"]);
    assert!(pool.peek("quiet").is_some());
    advance(Duration::from_secs(1)).await;
    assert!(pool.resume("quiet").is_none());
    pool.prune();
    pool.peek("short").unwrap().running.set(false);
    advance(Duration::from_secs(119)).await;
    assert_eq!(pool.working(), ["long"]);
    assert!(pool.peek("short").is_some());
    advance(Duration::from_secs(1)).await;
    pool.prune();
    assert!(pool.peek("short").is_none());
    // The original pin began after the first idle interval. Only the last
    // successful renewal moves the next probe, never the four-hour bound.
    advance(Duration::from_secs(4 * 3600 - 240)).await;
    assert_eq!(pool.working(), ["long"]);
    advance(Duration::from_secs(120)).await;
    assert!(pool.resume("long").is_none());
    assert!(pool.is_empty());
}

#[tokio::test(start_paused = true)]
async fn prune_dead_children_before_evicting_the_oldest_valid_child() {
    let mut pool = Keeper::with_capacity(1);
    for lane in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        pool.keep(lane, Child::new(lane, true), Phase::Ended, false)
            .unwrap();
        advance(Duration::from_secs(1)).await;
    }
    pool.peek("c").unwrap().exited.set(true);
    for lane in ["i", "j"] {
        pool.keep(lane, Child::new(lane, true), Phase::Ended, false)
            .unwrap();
    }
    assert_eq!(pool.working(), ["b", "d", "e", "f", "g", "h", "i", "j"]);
}

fn stream(runtime: &str) -> (DuplexStream, SessionOutput<BufReader<DuplexStream>>) {
    let (tx, rx) = duplex(1024);
    (tx, SessionOutput::new(BufReader::new(rx).lines(), runtime))
}

async fn send(tx: &mut DuplexStream, frame: Value) {
    tx.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
}

async fn until(condition: impl Fn() -> bool) {
    timeout(Duration::from_secs(2), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn late_completions_clear_the_pin_and_resume_preserves_the_partial_line() {
    let (mut tx, mut output) = stream("codex");
    let item = |method: &str, item: Value| json!({"method":method,"params":{"item":item}});
    let agent =
        |status: &str| json!({"type":"subAgentActivity","kind":status,"agentThreadId":"child"});
    let tool = json!({"type":"commandExecution","id":"tool"});
    send(&mut tx, item("item/started", tool.clone())).await;
    output.next_line().await.unwrap().unwrap();
    assert!(output.busy());
    output.park();
    send(&mut tx, item("item/started", agent("started"))).await;
    send(&mut tx, item("item/completed", tool)).await;
    send(&mut tx, item("item/completed", agent("interrupted"))).await;
    until(|| !output.busy()).await;
    // More than one buffer's worth guarantees the idle reader has consumed
    // at least part of this unterminated frame before the handoff.
    let prefix = "q".repeat(2048);
    timeout(Duration::from_secs(2), tx.write_all(prefix.as_bytes()))
        .await
        .unwrap()
        .unwrap();
    output.resume();
    let (sent, received) = timeout(Duration::from_secs(2), async {
        tokio::join!(tx.write_all(b"!\n"), output.next_line())
    })
    .await
    .unwrap();
    sent.unwrap();
    assert_eq!(received.unwrap().unwrap(), format!("{prefix}!"));
    output.park();
    drop(tx);
    until(|| !output.open()).await;
}

#[tokio::test]
async fn acp_schedules_and_non_daemon_commands_pin_until_their_own_end() {
    let (mut tx, mut output) = stream("antigravity");
    for (update, busy) in [
        (
            json!({"toolCallId":"d","kind":"execute","rawInput":{"IsDaemon":true}}),
            false,
        ),
        (json!({"toolCallId":"s","title":"Run schedule"}), true),
        (json!({"toolCallId":"c","kind":"execute"}), true),
        (json!({"toolCallId":"s","status":"completed"}), true),
        (json!({"toolCallId":"c","status":"failed"}), false),
    ] {
        let mut frame = json!({"method":"session/update","params":{"update":update}});
        frame["params"]["update"]["sessionUpdate"] = json!("tool_call_update");
        send(&mut tx, frame).await;
        output.next_line().await.unwrap().unwrap();
        assert_eq!(output.busy(), busy);
    }
}

mod stopping {
    use super::*;
    use std::{pin::pin, sync::Mutex};
    use tokio::sync::watch;

    #[derive(Debug)]
    struct Blocked {
        id: &'static str,
        stopped: watch::Receiver<bool>,
        resumed: bool,
    }

    type Pool = Mutex<Keeper<Blocked>>;

    fn offer(pool: &Pool, lane: &str, id: &'static str) -> watch::Sender<bool> {
        let (done, stopped) = watch::channel(false);
        let child = Blocked {
            id,
            stopped,
            resumed: false,
        };
        pool.lock()
            .unwrap()
            .keep(lane, child, Phase::Ended, false)
            .unwrap();
        done
    }

    impl KeptSession for Blocked {
        fn last_attempt(&self) -> &str {
            self.id
        }
        fn alive(&mut self) -> bool {
            !self.resumed || self.id != "died"
        }
        fn busy(&self) -> bool {
            false
        }
        fn park_output(&mut self) {}
        fn resume_output(&mut self) {
            self.resumed = true;
        }
        fn stop(self) -> Option<watch::Receiver<bool>> {
            Some(self.stopped)
        }
    }

    const WAIT: Duration = Duration::from_millis(10);

    #[tokio::test(start_paused = true)]
    async fn both_replaced_children_must_stop_in_either_order() {
        for reverse in [false, true] {
            let pool = Pool::default();
            let a = offer(&pool, "lane", "a");
            let b = offer(&pool, "lane", "b");
            let _c = offer(&pool, "lane", "c");
            let mut take = pin!(Keeper::acquire(&pool, "lane", true));
            assert!(timeout(WAIT, &mut take).await.is_err());
            let (early, late) = if reverse { (b, a) } else { (a, b) };
            early.send(true).unwrap();
            assert!(timeout(WAIT, &mut take).await.is_err());
            late.send(true).unwrap();
            let child = timeout(WAIT, take).await.unwrap().unwrap().unwrap();
            assert_eq!(child.id, "c");
            assert!(child.resumed);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_stop_during_acquisition_is_also_awaited() {
        let pool = Pool::default();
        let first = offer(&pool, "lane", "first");
        let second = offer(&pool, "lane", "second");
        let mut take = pin!(Keeper::acquire(&pool, "lane", false));
        assert!(timeout(WAIT, &mut take).await.is_err());
        let _last = offer(&pool, "lane", "last");
        first.send(true).unwrap();
        assert!(timeout(WAIT, &mut take).await.is_err());
        second.send(true).unwrap();
        let child = timeout(WAIT, take).await.unwrap().unwrap().unwrap();
        assert_eq!(child.id, "last");
        assert!(!child.resumed);
    }

    #[tokio::test(start_paused = true)]
    async fn pruned_sessions_block_only_their_own_lanes() {
        let pool = Pool::default();
        let a = offer(&pool, "a", "first");
        let b = offer(&pool, "b", "second");
        advance(runner_rust::lifecycle::IDLE).await;
        pool.lock().unwrap().prune();
        assert!(pool.lock().unwrap().is_empty());
        for lane in ["a", "b"] {
            assert!(
                timeout(WAIT, Keeper::acquire(&pool, lane, true))
                    .await
                    .is_err()
            );
        }
        a.send(true).unwrap();
        drop(a);
        assert!(
            timeout(WAIT, Keeper::acquire(&pool, "a", true))
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        assert!(
            timeout(WAIT, Keeper::acquire(&pool, "b", true))
                .await
                .is_err()
        );
        b.send(true).unwrap();
        assert!(
            timeout(WAIT, Keeper::acquire(&pool, "b", true))
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn failed_resume_and_expiry_cannot_skip_their_own_stop() {
        for id in ["died", "expired"] {
            let pool = Pool::default();
            let done = offer(&pool, "lane", id);
            if id == "expired" {
                advance(runner_rust::lifecycle::IDLE).await;
            }
            assert!(
                timeout(WAIT, Keeper::acquire(&pool, "lane", true))
                    .await
                    .is_err()
            );
            assert!(
                timeout(WAIT, Keeper::acquire(&pool, "lane", false))
                    .await
                    .is_err()
            );
            done.send(true).unwrap();
            assert!(
                timeout(WAIT, Keeper::acquire(&pool, "lane", true))
                    .await
                    .unwrap()
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn release_and_cold_replacement_block_another_take_until_exit() {
        for cold in [false, true] {
            let pool = Pool::default();
            let done = offer(&pool, "lane", "old");
            if cold {
                let taken = Keeper::acquire(&pool, "lane", true).await.unwrap().unwrap();
                // Dropping the waiting caller cannot drop the watch.
                assert!(
                    timeout(WAIT, Keeper::release(&pool, "lane", taken))
                        .await
                        .is_err()
                );
            } else {
                assert_eq!(pool.lock().unwrap().end_kept(&["old".into()]), 1);
            }
            let mut waiting = pin!(Keeper::acquire(&pool, "lane", true));
            assert!(timeout(WAIT, &mut waiting).await.is_err());
            done.send(true).unwrap();
            assert!(timeout(WAIT, waiting).await.unwrap().unwrap().is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_stop_confirmation_blocks_retries() {
        let pool = Pool::default();
        let done = offer(&pool, "lane", "first");
        assert_eq!(pool.lock().unwrap().end_kept(&["first".into()]), 1);
        drop(done);
        for _ in 0..2 {
            pool.lock().unwrap().prune();
            assert!(Keeper::acquire(&pool, "lane", true).await.is_err());
        }
        assert!(
            Keeper::acquire(&pool, "other", true)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn capacity_eviction_tracks_the_evicted_lane() {
        let pool = Pool::default();
        let old = offer(&pool, "old", "first");
        let _others: Vec<_> = (0..8)
            .map(|n| offer(&pool, &n.to_string(), "other"))
            .collect();
        assert!(
            timeout(WAIT, Keeper::acquire(&pool, "old", true))
                .await
                .is_err()
        );
        assert!(
            timeout(WAIT, Keeper::acquire(&pool, "7", true))
                .await
                .unwrap()
                .unwrap()
                .is_some()
        );
        old.send(true).unwrap();
        assert!(Keeper::acquire(&pool, "old", true).await.unwrap().is_none());
    }
}
