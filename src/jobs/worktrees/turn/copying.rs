//! Writing a task's first checkout. An engine writes one at a time, and one
//! that runs out of time is taken away before its turn is refused.
use super::{Repository, Tree, digest, git, session, text};
use crate::jobs::process::git_status;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fmt, fs, io::ErrorKind, time::Duration};
use tokio::time::{sleep, timeout};

#[cfg(all(test, unix))]
mod tests;

const LIMIT_MS: u64 = 60_000;

/// Another task's copy is being written. Wait for it holding no lock.
#[derive(Debug)]
pub(super) struct Busy;

impl fmt::Display for Busy {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("another task's checkout is being written")
    }
}

impl std::error::Error for Busy {}

#[derive(Debug)]
pub(super) struct TimedOut {
    left: Option<String>,
}

impl fmt::Display for TimedOut {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("the task's checkout did not finish in time")?;
        match &self.left {
            Some(why) => write!(out, " and could not be cleared ({why})"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for TimedOut {}

/// Whether this task's turn will write a new copy. A base without an upstream
/// is used directly, so its turn has no reason to stand in line.
pub(super) async fn needed(repo: &Repository, task: &str) -> Result<bool> {
    let session = format!("sessions/{}/{task}/.git", digest(&repo.name));
    if repo.workspace.join(session).try_exists()? {
        return Ok(false);
    }
    Ok(!repo.base.try_exists()? || session::upstream(repo).await?.is_some())
}

/// Finish an `initializing` session within the limit. The caller holds the
/// repository, link and path locks throughout, including the cleanup.
pub(in crate::jobs::worktrees) async fn bounded(tree: &mut Tree, input: &Value) -> Result<()> {
    // Only a folder this call creates may be removed. One left by an earlier
    // process can hold work, so the usual recovery checks apply to it.
    if tree.marker.checkout_state != "initializing" || tree.dir.try_exists()? {
        return tree.add("add", &Value::Null).await;
    }
    let limit = input["checkout_timeout_ms"].as_u64().unwrap_or(LIMIT_MS);
    ensure!((1..=LIMIT_MS).contains(&limit), "invalid checkout timeout");
    let branch = format!("refs/heads/{}", tree.marker.branch);
    let existing = tree.repo.resolve(&branch).await?;
    if let Some(tip) = &existing {
        ensure!(
            tip == &tree.marker.expected_head,
            "session branch changed before checkout"
        );
    }
    let made = existing.is_none();
    if made {
        // Reserve the exact ref with a must-not-exist precondition. A
        // preceding absence check alone cannot prove who created the ref.
        git(
            &tree.repo.base,
            &["update-ref", &branch, &tree.marker.expected_head, ""],
        )
        .await?;
    }
    // Dropping the unfinished step kills Git's whole process group.
    let copied = timeout(Duration::from_millis(limit), tree.add("add", &Value::Null)).await;
    if let Ok(result) = copied {
        return result;
    }
    if tree.marker.checkout_state != "initializing" {
        // The copy was written and checked. Only the short tail is left.
        return tree.run_setup(&Value::Null).await;
    }
    let left = discard(tree, made.then_some(branch.as_str()))
        .await
        .err()
        .map(|error| error.to_string());
    Err(TimedOut { left }.into())
}

async fn discard(tree: &mut Tree, made: Option<&str>) -> Result<()> {
    let base = tree.repo.base.clone();
    let path = text(&tree.dir)?.to_owned();
    let mut tries = 0;
    loop {
        // Forced twice because Git locks a worktree until it is written. This
        // names one registration, while a prune could drop a neighbor's.
        let remove = ["worktree", "remove", "--force", "--force", path.as_str()];
        git_status(&base, &remove).await?;
        let dir = tree.dir.clone();
        let cleared = tokio::task::spawn_blocking(move || match fs::remove_dir_all(dir) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        })
        .await?;
        let listed = git(&base, &["worktree", "list", "--porcelain"])
            .await?
            .lines()
            .any(|line| line.strip_prefix("worktree ") == Some(path.as_str()));
        if cleared.is_ok() && !listed {
            break;
        }
        // A killed process may still be finishing its last write.
        tries += 1;
        ensure!(tries < 20, "files or registration remain");
        sleep(Duration::from_millis(50)).await;
    }
    if let Some(branch) = made
        && tree.repo.resolve(branch).await?.is_some()
    {
        let target = &tree.marker.expected_head;
        ensure!(
            !git(&base, &["worktree", "list", "--porcelain"])
                .await?
                .lines()
                .any(|line| line.strip_prefix("branch ") == Some(branch)),
            "another worktree acquired the new branch"
        );
        git(&base, &["update-ref", "-d", branch, target])
            .await
            .context("the new branch moved")?;
    }
    // Retry an existing branch at its recorded tip. Queued sessions may
    // create a new branch only and deliberately reject an unowned name.
    if made.is_some() {
        tree.transition("queued")?;
    }
    Ok(())
}
