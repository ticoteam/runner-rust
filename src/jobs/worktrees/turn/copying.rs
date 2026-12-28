//! Writing a task's first checkout. An engine writes one at a time, and one
//! that times out with unrecognized contents is left for explicit recovery.
use super::{Repository, Tree, digest, git, session, text};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fmt, fs, io::ErrorKind, time::Duration};
#[cfg(all(test, unix))]
use tokio::time::sleep;
use tokio::time::timeout;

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
    // Do not let a future open treat a partial copy as a stale creation
    // lock. Only the successful cleanup below makes it retryable again.
    tree.transition("needs_recovery")?;
    let left = discard(tree, made.then_some(branch.as_str()))
        .await
        .err()
        .map(|error| error.to_string());
    Err(TimedOut { left }.into())
}

fn untouched(dir: &std::path::Path, admin: &std::path::Path, branch: &str) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        ensure!(
            entry.file_name() == ".git" && entry.file_type()?.is_file(),
            "partial checkout contains work"
        );
    }
    for entry in fs::read_dir(admin)? {
        let entry = entry?;
        let name = entry.file_name();
        match name.to_str() {
            Some("logs" | "refs") if entry.file_type()?.is_dir() => (),
            Some("HEAD" | "gitdir" | "commondir" | "locked" | "ORIG_HEAD" | "index.lock")
                if entry.file_type()?.is_file() =>
            {
                ()
            }
            _ => anyhow::bail!("unexpected Git state during checkout"),
        }
    }
    ensure!(
        fs::read_to_string(admin.join("locked"))?.trim() == "initializing"
            && fs::read_to_string(admin.join("HEAD"))?.trim() == format!("ref: {branch}"),
        "checkout lock or branch changed"
    );
    Ok(())
}

async fn discard(tree: &mut Tree, made: Option<&str>) -> Result<()> {
    let base = tree.repo.base.clone();
    let path = text(&tree.dir)?.to_owned();
    let branch = format!("refs/heads/{}", tree.marker.branch);
    ensure!(
        tree.repo.resolve(&branch).await?.as_ref() == Some(&tree.marker.expected_head),
        "checkout branch moved"
    );
    match tree.dir.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        Err(err) => return Err(err.into()),
        Ok(_) => {
            let admin = tree.registration()?;
            untouched(&tree.dir, &admin, &branch)?;
            // Never force-remove a worktree. Keep both halves intact outside
            // Git's worktrees directory, even if a late writer has a handle
            // open. A private destination prevents overwriting another copy.
            let archive = tree
                .repo
                .workspace
                .join(format!("interrupted-checkout-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&archive)?;
            let copy = archive.join("checkout");
            fs::rename(&tree.dir, &copy)?;
            untouched(&copy, &admin, &branch)?;
            fs::rename(&admin, archive.join("registration"))?;
        }
    }
    ensure!(
        tree.dir
            .symlink_metadata()
            .is_err_and(|err| err.kind() == ErrorKind::NotFound)
            && !git(&base, &["worktree", "list", "--porcelain"])
                .await?
                .lines()
                .any(|line| line.strip_prefix("worktree ") == Some(path.as_str())),
        "files or registration remain"
    );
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
    tree.transition(if made.is_some() {
        "queued"
    } else {
        "initializing"
    })?;
    Ok(())
}
