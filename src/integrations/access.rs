//! A disabled permission drops the sender. Restoration creates a new
//! channel, so an earlier request cannot cross a revoke/restore cycle.
use super::{Heartbeat, Integrations};
use anyhow::{Result, bail, ensure};
use std::collections::BTreeMap;
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct Permissions {
    model: Option<watch::Sender<()>>,
    pages: BTreeMap<String, watch::Sender<()>>,
    deny_model: bool,
    deny_browser: bool,
    bots: Option<Vec<String>>,
}

fn allows(bots: &Option<Vec<String>>, bot: &str) -> bool {
    bots.as_ref()
        .is_none_or(|ids| ids.iter().any(|id| id == bot))
}

impl Permissions {
    pub(super) fn update(&mut self, beat: &Heartbeat) {
        self.deny_model = beat.model_exit == Some(false);
        self.deny_browser = beat.browser_exit == Some(false);
        self.bots.clone_from(&beat.browser_exit_bots);
        if self.deny_model {
            self.model = None;
        }
        self.pages.retain(|bot, sender| {
            !self.deny_browser && sender.receiver_count() != 0 && allows(&self.bots, bot)
        });
    }
}

pub(super) struct Access(watch::Receiver<()>);

impl Access {
    pub(super) fn check(&self) -> Result<()> {
        ensure!(self.0.has_changed().is_ok(), "permission revoked");
        Ok(())
    }

    pub(super) async fn during<T>(&mut self, work: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.0.changed() => bail!("permission revoked"),
            result = work => {
                self.check()?;
                result
            }
        }
    }
}

impl Integrations {
    pub(super) fn model_access(&self) -> Result<Access> {
        let access = &mut self.0.state.lock().unwrap().permissions;
        ensure!(!access.deny_model, "model exit disabled");
        let sender = access.model.get_or_insert_with(|| watch::channel(()).0);
        Ok(Access(sender.subscribe()))
    }

    pub(super) fn browser_access(&self, bot: &str) -> Result<Access> {
        let access = &mut self.0.state.lock().unwrap().permissions;
        ensure!(
            !access.deny_browser && allows(&access.bots, bot),
            "exit disabled"
        );
        access
            .pages
            .retain(|_, sender| sender.receiver_count() != 0);
        let sender = access
            .pages
            .entry(bot.to_owned())
            .or_insert_with(|| watch::channel(()).0);
        Ok(Access(sender.subscribe()))
    }
}
