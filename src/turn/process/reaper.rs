//! Bounds how long an attempt waits for its owned child to be reaped. The
//! cleanup runs in a task of its own and is never cancelled by the deadline.
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::{future::Future, io, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

/// The longest an attempt waits, counted from the first forced stop.
pub(super) const LIMIT: Duration = Duration::from_secs(6);
/// How far past the deadline the pending control starts its wait.
pub(super) const OVERRUN: Duration = Duration::from_secs(1);

/// What a synthetic run does to the wait. The child is always stopped and
/// always reaped, whichever is chosen.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::turn) enum Control {
    #[default]
    Success,
    /// The wait outlasts the deadline.
    Pending,
    /// The wait ends without confirming that the child is gone.
    Interrupted,
}

impl Control {
    /// Read `codex_reaper` from the `faults` integration fixture.
    pub(in crate::turn) fn from_setting(faults: &Value) -> Result<Self> {
        if faults["synthetic"] != true {
            return Ok(Self::Success);
        }
        Ok(match &faults["codex_reaper"] {
            Value::Null => Self::Success,
            name if name == "success" => Self::Success,
            name if name == "pending" => Self::Pending,
            name if name == "interrupted" => Self::Interrupted,
            _ => bail!("unknown Codex reaper control"),
        })
    }
}

/// Why the child was not seen to be reaped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Incomplete {
    TimedOut,
    Interrupted,
}

impl Incomplete {
    /// The payload of a `diagnostic` event. It never has a process count,
    /// because nothing was confirmed to have stopped.
    pub(super) fn diagnostic(self) -> Value {
        let reason = match self {
            Self::TimedOut => "Timed out waiting for the Codex app-server to be reaped.",
            Self::Interrupted => "Could not reap the Codex app-server.",
        };
        json!({"text":format!("Codex process cleanup incomplete. {reason}")})
    }
}

pub(super) struct Watch {
    /// Becomes true only after the cleanup succeeds.
    pub(super) reaped: watch::Receiver<bool>,
    until: Instant,
}

impl Watch {
    pub(super) fn start(
        until: Instant,
        cleanup: impl Future<Output = io::Result<()>> + Send + 'static,
    ) -> Self {
        let (done, reaped) = watch::channel(false);
        // Detached on purpose. A failure drops the sender without a value.
        tokio::spawn(async move {
            if cleanup.await.is_ok() {
                done.send_replace(true);
            }
        });
        Self { reaped, until }
    }

    /// Wait until the deadline. Returning or being cancelled leaves the
    /// cleanup task running.
    pub(super) async fn finish(self) -> std::result::Result<(), Incomplete> {
        let Self { mut reaped, until } = self;
        let confirmed = async { reaped.wait_for(|gone| *gone).await.is_ok() };
        match timeout_at(until, confirmed).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Incomplete::Interrupted),
            Err(_) => Err(Incomplete::TimedOut),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    /// A cleanup that ends when the test says so, or fails if it never does.
    fn controlled() -> (oneshot::Sender<()>, Watch) {
        let (finish, finished) = oneshot::channel();
        let watch = Watch::start(Instant::now() + LIMIT, async move {
            finished.await.map_err(io::Error::other)
        });
        (finish, watch)
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_reaper_is_reported_at_six_seconds_and_still_finishes() {
        let (finish, watch) = controlled();
        let mut reaped = watch.reaped.clone();
        let start = Instant::now();
        let report = watch.finish().await.unwrap_err().diagnostic();
        assert_eq!(start.elapsed(), Duration::from_secs(6));
        assert_eq!(
            report,
            json!({"text":"Codex process cleanup incomplete. Timed out waiting for the Codex app-server to be reaped."})
        );
        assert!(finish.send(()).is_ok(), "the cleanup is still running");
        assert!(reaped.wait_for(|gone| *gone).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_wait_is_incomplete_at_once_and_has_no_count() {
        let (finish, watch) = controlled();
        let start = Instant::now();
        drop(finish);
        let report = watch.finish().await.unwrap_err().diagnostic();
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(
            report,
            json!({"text":"Codex process cleanup incomplete. Could not reap the Codex app-server."})
        );
        assert!(report.get("leftover_processes").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_reaped_child_is_success_even_if_the_deadline_has_passed() {
        let (finish, watch) = controlled();
        let mut reaped = watch.reaped.clone();
        finish.send(()).unwrap();
        assert!(reaped.wait_for(|gone| *gone).await.is_ok());
        tokio::time::advance(LIMIT * 2).await;
        assert_eq!(watch.finish().await, Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_waiter_leaves_the_cleanup_running() {
        let (finish, watch) = controlled();
        let mut reaped = watch.reaped.clone();
        let waiter = tokio::spawn(watch.finish());
        tokio::task::yield_now().await;
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert!(finish.send(()).is_ok());
        assert!(reaped.wait_for(|gone| *gone).await.is_ok());
    }

    #[test]
    fn only_the_synthetic_fixture_selects_a_control() {
        let read = |faults: Value| Control::from_setting(&faults);
        assert_eq!(read(Value::Null).unwrap(), Control::Success);
        assert_eq!(
            read(json!({"codex_reaper":"pending"})).unwrap(),
            Control::Success
        );
        for (name, control) in [
            ("success", Control::Success),
            ("pending", Control::Pending),
            ("interrupted", Control::Interrupted),
        ] {
            let faults = json!({"synthetic":true,"codex_reaper":name});
            assert_eq!(read(faults).unwrap(), control);
        }
        for unknown in [json!("later"), json!(true), json!(6)] {
            assert!(read(json!({"synthetic":true,"codex_reaper":unknown})).is_err());
        }
    }
}
