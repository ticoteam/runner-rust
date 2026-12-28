//! Per-supervisor lease executor. File and provider work on the main
//! executor cannot delay a due renewal. Connections belong to this pool.
use super::{Control, Hub};
use anyhow::Result;
use tokio::{
    runtime::{Builder, Runtime},
    sync::watch,
    task::JoinSet,
};

pub(super) struct Leases {
    runtime: Option<Runtime>,
    hub: Hub,
}

impl Leases {
    pub(super) fn new(origin: &str) -> Result<Self> {
        let hub = Hub::new(origin)?;
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("runner-lease")
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
            hub,
        })
    }

    pub(super) fn supervise(
        &self,
        tasks: &mut JoinSet<()>,
        id: &str,
        signal: watch::Sender<Control>,
        duration: f64,
    ) -> tokio::task::AbortHandle {
        tasks.spawn_on(
            crate::placement::renew(self.hub.clone(), id.into(), signal, duration),
            self.runtime.as_ref().expect("live lease executor").handle(),
        )
    }
}

impl Drop for Leases {
    fn drop(&mut self) {
        // The last Engine can be dropped inside the main async runtime.
        // Each turn already aborts and joins its own renewal before return.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, ErrorKind, Write},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };

    #[tokio::test(flavor = "current_thread")]
    async fn renewal_and_stop_do_not_need_a_free_turn_worker() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let pool = Leases::new(&format!("http://{}", listener.local_addr()?))?;
        let mut jobs = JoinSet::new();
        let (control, seen) = watch::channel(Control::Run);
        let _renewal = pool.supervise(&mut jobs, "blocked", control, 2.0);

        // No await until both the request and stop instruction have been observed.
        // The only worker on this test's runtime is deliberately occupied.
        let until = Instant::now() + Duration::from_secs(3);
        let mut peer = loop {
            match listener.accept() {
                Ok((peer, _)) => break peer,
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e.into()),
            }
        };
        peer.set_nonblocking(false)?;
        peer.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut lines = BufReader::new(&peer).lines();
        assert_eq!(
            lines.next().unwrap()?,
            "POST /api/v2/attempts/blocked/renew HTTP/1.1"
        );
        for line in lines {
            if line?.is_empty() {
                break;
            }
        }
        let body = r#"{"stop":true,"stop_reason":"blocked fixture","lease_seconds":60}"#;
        write!(
            peer,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{body}",
            body.len()
        )?;
        while *seen.borrow() == Control::Run && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*seen.borrow(), Control::Stop("blocked fixture".into()));
        jobs.shutdown().await;
        assert!(jobs.is_empty());
        Ok(())
    }
}
