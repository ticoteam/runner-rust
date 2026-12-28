//! Only the managed base has a sealed upstream. Explicit computer worktrees
//! have a registered target instead and must never follow main implicitly.
use super::{CatchUp, Repository, git, git_status, inside, other_operation, text};
use anyhow::{Result, ensure};
use std::time::Duration;

mod moved;

const TRACKING: &str = "refs/remotes/origin/main";
const STAGED: &str = "refs/tico/fetched/origin/main";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::jobs) enum Fetch {
    Foreground,
    Chat,
    SameAttempt,
}

impl Repository {
    pub(in crate::jobs) async fn on_main(&self) -> Result<bool> {
        self.verify_base()?;
        let (status, branch) = git_status(&self.base, &["symbolic-ref", "-q", "HEAD"]).await?;
        ensure!(
            matches!(status.code(), Some(0 | 1)),
            "cannot inspect checkout branch"
        );
        Ok(branch == "refs/heads/main")
    }

    // Read the sealed source directly. This keeps the maintenance mirror and
    // its own FETCH_HEAD untouched, even when a source branch is rewritten.
    async fn fetch_main(&self, stage: bool) -> Result<()> {
        self.check_config(&self.source, false)?;
        let target = if stage { STAGED } else { TRACKING };
        let mapping = format!("+refs/heads/main:{target}");
        let mut args = vec!["fetch", "--no-tags", "--no-auto-maintenance", "--refmap="];
        if stage {
            args.push("--no-write-fetch-head");
        }
        args.extend([text(&self.source)?, &mapping]);
        tokio::time::timeout(Duration::from_secs(45), git(&self.base, &args)).await??;
        Ok(())
    }

    pub(in crate::jobs) async fn prefetch(&self) -> Result<()> {
        ensure!(self.on_main().await?, "checkout changed branch");
        self.fetch_main(true).await
    }

    async fn promote(&self) -> Result<bool> {
        let Some(old) = self.resolve(TRACKING).await? else {
            return Ok(false);
        };
        let Some(next) = self.resolve(STAGED).await? else {
            return Ok(true);
        };
        if old == next || self.ancestor(&next, &old).await? {
            return Ok(true);
        }
        if !self.ancestor(&old, &next).await? {
            return Ok(false);
        }
        let (updated, _) = git_status(
            &self.base,
            &["update-ref", "--no-deref", TRACKING, &next, &old],
        )
        .await?;
        Ok(updated.success())
    }

    pub(in crate::jobs) async fn pull(
        &self,
        shared: bool,
        mut plan: Fetch,
    ) -> Result<(CatchUp, Option<Fetch>)> {
        if !self.base.try_exists()? {
            return Ok((self.catch_up().await?, Some(Fetch::Foreground)));
        }
        if !self.on_main().await? {
            return Ok((CatchUp::Current, None));
        }
        if self.mirror.try_exists()? {
            self.check_config(&self.mirror, false)?;
        }
        if self.source.try_exists()? {
            self.check_config(&self.source, false)?;
        }
        if shared {
            let metadata = self.base.join(".git");
            if other_operation(&metadata)? || inside(&metadata, "MERGE_HEAD")?.try_exists()? {
                return Ok((CatchUp::Kept("a Git operation is in progress"), None));
            }
            let status = git(&self.base, &["status", "--porcelain", "--ignored", "-z"]).await?;
            if !status.is_empty() {
                return Ok((CatchUp::Kept("it has uncommitted changes"), None));
            }
        }
        if plan == Fetch::Chat && !self.promote().await.unwrap_or(false) {
            plan = Fetch::Foreground;
        }
        if plan == Fetch::Foreground {
            // Retire any stale private tip before fetching. A later chat
            // cannot resurrect a commit from a previous branch history.
            git(&self.base, &["update-ref", "--no-deref", "-d", STAGED]).await?;
            if self.fetch_main(false).await.is_err() {
                return Ok((CatchUp::Retry, None));
            }
        }
        let result = if shared {
            self.rebase_shared().await?
        } else {
            self.fast_forward(TRACKING).await?
        };
        Ok((result, Some(plan)))
    }

    async fn rebase_shared(&self) -> Result<CatchUp> {
        if self.ancestor(TRACKING, "HEAD").await? {
            return Ok(CatchUp::Current);
        }
        if self.ancestor("HEAD", TRACKING).await? {
            return self.fast_forward(TRACKING).await;
        }
        let args = ["rebase", "--quiet", "--no-autostash", TRACKING];
        let result = tokio::time::timeout(Duration::from_secs(45), git(&self.base, &args)).await;
        if matches!(result, Ok(Ok(_))) {
            return Ok(CatchUp::Current);
        }
        if other_operation(&self.base.join(".git"))? {
            git(&self.base, &["rebase", "--abort"]).await?;
        }
        Ok(CatchUp::Kept("its local commits could not be rebased"))
    }
}
