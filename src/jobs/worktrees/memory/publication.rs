//! Post-turn publication under the managed base's existing repository lock.
use super::{Repository, apply_update, available, git, prepare_update, revision};
use crate::jobs::{process::git_status, repositories::text};
use anyhow::{Result, ensure};
use std::path::Path;

#[cfg(test)]
mod tests;

pub(super) const MAIN: &str = "refs/heads/main";

async fn main_tip(repo: &Repository) -> Result<String> {
    repo.verify()?;
    available(&repo.base.join(".git"))?;
    ensure!(
        git(&repo.base, &["symbolic-ref", "HEAD"]).await? == MAIN,
        "base branch changed"
    );
    let head = git(&repo.base, &["rev-parse", MAIN]).await?;
    revision(&head)?;
    Ok(head)
}

// A stale sender may lack the remote commit altogether. In that case Git
// reports "fetch first" instead of "non-fast-forward". No other failure
// authorizes a merge or a second push.
pub(super) async fn push(dir: &Path, bare: &Path, head: &str) -> Result<bool> {
    let mapping = format!("{}:{MAIN}", revision(head)?);
    let (status, report) = git_status(dir, &["push", "--porcelain", text(bare)?, &mapping]).await?;
    if status.success() {
        return Ok(true);
    }
    let behind = report.lines().any(|line| {
        line.starts_with("!\t")
            && matches!(
                line.rsplit('\t').next(),
                Some("[rejected] (fetch first)" | "[rejected] (non-fast-forward)")
            )
    });
    ensure!(behind, "memory push failed");
    Ok(false)
}

impl Repository {
    pub(in crate::jobs::worktrees) async fn publish_memory(&self) -> Result<()> {
        let head = main_tip(self).await?;
        // Only send a new memory commit on top of known source history.
        // In particular, never include unrelated local commits implicitly.
        ensure!(
            self.ancestor(&format!("{head}^"), "refs/remotes/origin/main")
                .await?,
            "unpublished local history precedes memory"
        );

        let receiver = self.memory_receiver().await?;
        let bare = receiver.path();
        if push(&self.base, bare, &head).await? {
            return self.publish_main(&head).await;
        }

        let incoming = git(bare, &["rev-parse", MAIN]).await?;
        git(
            &self.base,
            &[
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                text(bare)?,
                revision(&incoming)?,
            ],
        )
        .await?;
        ensure!(
            self.ancestor(&format!("{head}^"), &incoming).await?,
            "source history changed"
        );
        let target = prepare_update(self, &self.base, &head, incoming).await?;
        ensure!(main_tip(self).await? == head, "base branch changed");
        apply_update(&self.base, &target).await?;
        ensure!(
            main_tip(self).await? == target && push(&self.base, bare, &target).await?,
            "memory push retry failed"
        );
        self.publish_main(&target).await
    }

    // The source has a checked-out main. Keep the receiver disposable so
    // a refused push or source update cannot strand the shared mirror.
    pub(super) async fn memory_receiver(&self) -> Result<tempfile::TempDir> {
        self.verify()?;
        let receiver = tempfile::tempdir_in(&self.workspace)?;
        git(
            receiver.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                "--template=",
                "--single-branch",
                "--branch=main",
                text(&self.source)?,
                ".",
            ],
        )
        .await?;
        Ok(receiver)
    }
}
