use super::{Tree, git, inside, other_operation, text};
use anyhow::{Context, Result, ensure};
use std::{fs, path::PathBuf};

impl Tree {
    /// Report divergence from the task branch, if fetched. Without one,
    /// count unpublished commits and exclude backup refs from publication.
    pub(super) async fn distance(&self) -> Result<(u64, u64)> {
        let upstream = format!("refs/remotes/origin/{}", self.marker.branch);
        if let Some(tip) = self.repo.resolve(&upstream).await? {
            let range = format!("HEAD...{tip}");
            let counts = git(&self.dir, &["rev-list", "--left-right", "--count", &range]).await?;
            let mut pair = counts.split_whitespace();
            let ahead = pair.next().context("missing ahead count")?.parse()?;
            let behind = pair.next().context("missing behind count")?.parse()?;
            return Ok((ahead, behind));
        }
        let count = git(
            &self.dir,
            &[
                "rev-list",
                "--count",
                "HEAD",
                "--not",
                "--exclude=origin/wip/*",
                "--remotes=origin",
            ],
        )
        .await?;
        Ok((count.parse()?, 0))
    }

    /// A release must not manufacture commits, abort a merge or push a
    /// backup. Confirm publication at the sealed source, even when the
    /// fetched copy of a deleted branch still exists in the mirror.
    pub(super) async fn check_release(&self, head: &str) -> Result<()> {
        let registration = self.registration()?;
        ensure!(
            !other_operation(&registration)?
                && !inside(&registration, "MERGE_HEAD")?.try_exists()?
                && git(&self.dir, &["status", "--porcelain", "-z"])
                    .await?
                    .is_empty(),
            "kept unfinished checkout"
        );
        for branch in ["main", &self.marker.branch] {
            let reference = format!("refs/heads/{branch}");
            let Some(tip) = self.source_head(&reference).await? else {
                continue;
            };
            if self.repo.ancestor(head, &tip).await? {
                return Ok(());
            }
            // Rebased or cherry-picked changes can already be published.
            // An unpublished merge always requires explicit preservation.
            let range = format!("{tip}...{head}");
            let mut published = true;
            for filter in ["--merges", "--cherry-pick"] {
                let remaining = git(
                    &self.dir,
                    &["rev-list", "--right-only", filter, "--count", &range],
                )
                .await?;
                if remaining != "0" {
                    published = false;
                    break;
                }
            }
            if published {
                return Ok(());
            }
        }
        anyhow::bail!("kept unpublished commits")
    }

    /// Find only this link's stale Git entry. A global prune could drop
    /// another task's index while that task's directory is offline.
    pub(super) fn stale_registration(&self) -> Result<Option<PathBuf>> {
        let registrations = inside(&self.repo.base.join(".git"), "worktrees")?;
        if !registrations.try_exists()? {
            return Ok(None);
        }
        let expected = self.dir.join(".git");
        let mut found = None;
        for entry in fs::read_dir(registrations)? {
            let entry = entry?;
            ensure!(entry.file_type()?.is_dir(), "invalid Git registration");
            let path = entry.path();
            let reverse = inside(&path, "gitdir")?;
            ensure!(reverse.metadata()?.len() < 4096, "invalid Git directory");
            if fs::read_to_string(reverse)?.trim_end() != text(&expected)? {
                continue;
            }
            ensure!(found.is_none(), "ambiguous Git registration");
            let branch = format!("ref: refs/heads/{}", self.marker.branch);
            ensure!(
                fs::read_to_string(inside(&path, "commondir")?)?.trim() == "../.."
                    && fs::read_to_string(inside(&path, "HEAD")?)?.trim() == branch
                    && !inside(&path, "locked")?.try_exists()?
                    && !inside(&path, "MERGE_HEAD")?.try_exists()?
                    && !other_operation(&path)?,
                "kept changed or busy Git registration"
            );
            found = Some(path);
        }
        Ok(found)
    }

    pub(super) async fn finish_missing(&mut self) -> Result<()> {
        if let Some(path) = self.stale_registration()? {
            // An index can still hold the only copy of staged edits.
            ensure!(inside(&path, "index")?.is_file(), "missing worktree index");
            git(
                &self.repo.base,
                &[
                    "--git-dir",
                    text(&path)?,
                    "--work-tree",
                    text(&self.repo.base)?,
                    "diff-index",
                    "--cached",
                    "--quiet",
                    "HEAD",
                    "--",
                ],
            )
            .await
            .context("could not confirm an unchanged worktree index")?;
            self.transition("removing")?;
            ensure!(!self.dir.try_exists()?, "worktree reappeared");
            git(&self.repo.base, &["worktree", "remove", text(&self.dir)?]).await?;
            ensure!(!path.try_exists()?, "stale Git registration remains");
        }
        self.transition("removed")
    }
}
