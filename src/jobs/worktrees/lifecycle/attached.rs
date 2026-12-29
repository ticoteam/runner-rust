//! Certify a linked worktree someone made themselves. Certification writes
//! the local proof once and changes nothing in the checkout.
use super::{Jobs, Tree, checkout_row, creating, inside, other_checkouts, revision};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::path::Path;

impl Jobs {
    /// Register an existing worktree. Repeating the call after a lost reply
    /// returns the first proof, even if the branch has new commits since.
    pub async fn attach_worktree(&self, input: &Value) -> Result<Value> {
        let row = checkout_row(input)?;
        ensure!(
            row["setup_pending"] != true,
            "attached checkout setup is still pending"
        );
        for field in ["path", "branch"] {
            ensure!(
                row[field].as_str().is_some_and(|value| !value.is_empty()),
                "incomplete attachment identity"
            );
        }
        let mut claimed = self.claim_task(&row, false).await?;
        claimed.tree.certify(&self.root).await?;
        claimed.answer().await
    }
}

impl Tree {
    async fn certify(&mut self, root: &Path) -> Result<()> {
        if self.known {
            ensure!(
                self.marker.checkout_state == "ready"
                    && revision(&self.marker.expected_head).is_ok(),
                "no completed local proof for this attachment"
            );
            self.verify().await?;
            return Ok(());
        }
        let head = self.verify().await?;
        let registration = self.registration()?;
        ensure!(
            !creating(&registration) && inside(&registration, "index")?.is_file(),
            "attached checkout is still being written"
        );
        // A missing file may be a deletion or an unfinished checkout.
        ensure!(
            self.paths(&["ls-files", "--deleted", "-z"])
                .await?
                .is_empty(),
            "attached checkout has missing tracked files"
        );
        ensure!(
            !other_checkouts(root, &self.marker.link_id)?.contains(&Some(self.marker.path.clone())),
            "path belongs to another task link"
        );
        self.marker.expected_head = head.clone();
        self.marker.checkout_target = head;
        self.transition("ready")
    }
}
