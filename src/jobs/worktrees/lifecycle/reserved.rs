//! Write and set up a checkout reserved for a waiting task. Every phase is
//! saved locally and then given to the caller's recorder. A recorder failure
//! stops the work there, so the same reservation can be prepared again.
use super::{Jobs, Tree, checkout_row, git, revision, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs;

const FLOOR: u64 = 5 * 1024 * 1024 * 1024;
const PHASES: [&str; 4] = ["queued", "initializing", "checkout_ready", "setup_running"];

fn step(phase: &str) -> Option<usize> {
    PHASES.iter().position(|known| *known == phase)
}

impl Jobs {
    /// `checkout_state` in the row is the last phase the recorder accepted.
    /// The local phase may be at most one ahead of it. A failed setup is
    /// recorded as `setup_failed` and only the `setup` operation retries it.
    pub async fn prepare_worktree<F, Fut>(&self, input: &Value, mut record: F) -> Result<Value>
    where
        F: FnMut(Value) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let row = checkout_row(input)?;
        let phase = row["checkout_state"]
            .as_str()
            .filter(|phase| !phase.is_empty())
            .unwrap_or("queued");
        let recorded = step(phase).context("worktree is not waiting to be prepared")?;
        ensure!(row["busy"] != true, "task is busy");
        ensure!(
            recorded > 1 || row["free_bytes"].as_u64().is_none_or(|free| free >= FLOOR),
            "a new task worktree needs 5 GB free"
        );
        let mut claimed = self.claim_task(&row, true).await?;
        let tree = &mut claimed.tree;
        if tree.marker.checkout_state == "ready" {
            // Only the final report was lost. Never run setup again for it.
            tree.verify().await?;
        } else {
            let local = match tree.marker.checkout_state.as_str() {
                "removed" => 0,
                other => step(other).context("unfinished checkout cleanup")?,
            };
            ensure!(
                local == recorded || local == recorded + 1,
                "reservation does not match the local checkout record"
            );
            if local == 0 {
                tree.reserve(&row).await?;
            }
            if recorded == 0 {
                record(tree.progress()).await?;
            }
            if tree.marker.checkout_state == "initializing" {
                tree.materialize().await?;
            }
            if recorded < 2 {
                record(tree.progress()).await?;
            }
            ensure!(
                tree.verify().await? == tree.marker.expected_head,
                "checkout moved before setup"
            );
            if tree.marker.checkout_state == "checkout_ready" {
                ensure!(
                    git(&tree.dir, &["status", "--porcelain", "-z"])
                        .await?
                        .is_empty(),
                    "checkout changed before setup"
                );
                tree.transition("setup_running")?;
            }
            record(tree.progress()).await?;
            if let Err(error) = tree.run_setup(&row).await {
                let mut failed = tree.progress();
                failed["checkout_state"] = json!("setup_failed");
                return Err(match record(failed).await {
                    Ok(()) => error,
                    Err(_) => error.context("setup outcome was not recorded"),
                });
            }
        }
        record(tree.progress()).await?;
        claimed.answer().await
    }
}

impl Tree {
    fn progress(&self) -> Value {
        let marker = &self.marker;
        let ready = marker.checkout_state == "ready";
        json!({
            "link_id":marker.link_id, "task_id":marker.task_id, "branch":marker.branch,
            "state":if ready { "present" } else { "pending" },
            "checkout_state":marker.checkout_state, "setup_pending":!ready,
            "expected_head":marker.expected_head, "expected_base":marker.expected_base,
            "checkout_target":marker.checkout_target,
        })
    }

    /// Fix the commit before anything is written. A link whose checkout was
    /// removed can be reserved again once its path and registration are gone.
    async fn reserve(&mut self, row: &Value) -> Result<()> {
        ensure!(
            !self.dir.try_exists()?,
            "worktree path exists without a checkout record"
        );
        ensure!(
            self.stale_registration()?.is_none(),
            "Git still registers the missing checkout"
        );
        let target = match self.recovery.take() {
            Some(request) if self.marker.checkout_state == "queued" => {
                self.retired_target(request).await?
            }
            _ => self.target().await?,
        };
        if let Some(expected) = row["expected_head"].as_str().filter(|s| !s.is_empty()) {
            ensure!(expected == target, "checkout revision mismatch");
        }
        let branch = format!("refs/heads/{}", self.marker.branch);
        self.marker.starting_head = self.repo.resolve(&branch).await?;
        self.marker.expected_head = target.clone();
        self.marker.checkout_target = target;
        self.transition("initializing")
    }

    /// Write the reserved commit, or accept a whole checkout that an earlier
    /// process finished. Setup never starts here.
    async fn materialize(&mut self) -> Result<()> {
        let branch = self.marker.branch.clone();
        let target = revision(&self.marker.expected_head)?.to_owned();
        if self.dir.try_exists()? {
            self.finish_creation().await?;
        } else {
            ensure!(
                self.stale_registration()?.is_none(),
                "Git still registers the missing checkout"
            );
            let local = self.repo.resolve(&format!("refs/heads/{branch}")).await?;
            ensure!(
                local == self.marker.starting_head || local.as_ref() == Some(&target),
                "task branch moved since its reservation"
            );
            fs::create_dir_all(self.dir.parent().context("missing worktree parent")?)?;
            let path = text(&self.dir)?;
            let mut args = vec!["worktree", "add"];
            if local.is_some() {
                args.extend([path, branch.as_str()]);
            } else {
                args.extend(["-b", branch.as_str(), path, target.as_str()]);
            }
            git(&self.repo.base, &args).await?;
        }
        let current = self.verify().await?;
        ensure!(
            self.status().await?.is_empty(),
            "interrupted checkout contains edits"
        );
        if current != target {
            ensure!(
                self.marker.starting_head.as_ref() == Some(&current)
                    && self.repo.ancestor(&current, &target).await?,
                "interrupted checkout moved from its reserved commit"
            );
            git(&self.dir, &["merge", "--ff-only", &target]).await?;
            ensure!(self.verify().await? == target, "checkout head mismatch");
        }
        self.marker.starting_head = None;
        self.transition("checkout_ready")
    }
}
