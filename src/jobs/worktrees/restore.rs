//! Clear a task checkout's path for an explicit restore. Whatever sits there
//! is either this task's own checkout, a plain leftover that moves aside
//! whole, or something that stays exactly where it is.
use super::{Tree, git, inside, text};
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::Value;
use std::{fmt::Display, fs, io::ErrorKind, path::Path};

#[cfg(test)]
mod tests;

const OCCUPIED: &str = "Restore path already exists and is not a worktree";

/// Entries examined for nested checkouts. Dependency folders are part of an
/// ordinary leftover, so this is far above the limit for a live checkout.
const ENTRIES: usize = 200_000;

fn refused(reason: impl Display) -> anyhow::Error {
    anyhow!("{OCCUPIED}: {reason}")
}

/// Only a definite answer counts as absent. A path running through a plain
/// file cannot lead anywhere either.
fn absent(path: &Path) -> bool {
    const GONE: [ErrorKind; 2] = [ErrorKind::NotFound, ErrorKind::NotADirectory];
    path.symlink_metadata()
        .is_err_and(|error| GONE.contains(&error.kind()))
}

/// Whether the folder's `.git` entry could still lead to a repository. This
/// reads the entry instead of asking Git, whose failure can also mean a
/// refused owner or a damaged repository that someone may want to repair.
pub(super) fn holds_checkout(dir: &Path) -> Result<bool> {
    let dot = dir.join(".git");
    if absent(&dot) {
        return Ok(false);
    }
    let info = dot.symlink_metadata()?;
    if info.is_dir() {
        // Git accepts no directory without HEAD as a repository.
        return Ok(!absent(&dot.join("HEAD")));
    }
    if !info.is_file() || info.len() >= 4096 {
        return Ok(true);
    }
    let Ok(body) = String::from_utf8(fs::read(&dot)?) else {
        return Ok(true);
    };
    let target = body
        .strip_prefix("gitdir: ")
        .map(|path| path.trim_end_matches(['\r', '\n']))
        .filter(|path| !path.is_empty());
    Ok(target.is_some_and(|path| !absent(&dir.join(path))))
}

/// A checkout below the top level may be registered by its absolute path, so
/// moving it could break it. Links are never followed and move as they are.
fn no_nested_checkout(root: &Path, mut remaining: usize) -> Result<()> {
    let mut folders = vec![root.to_owned()];
    while let Some(dir) = folders.pop() {
        for entry in fs::read_dir(&dir)? {
            ensure!(remaining > 0, "it is too large to inspect");
            remaining -= 1;
            let entry = entry?;
            let git_entry = entry.file_name().eq_ignore_ascii_case(".git");
            ensure!(!git_entry || dir == root, "it contains another checkout");
            if !git_entry && entry.file_type()?.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(())
}

impl Tree {
    /// Move the whole folder with one rename. A failure before it changes
    /// nothing. After it, the folder's name on disk identifies it even if
    /// this record or the checkout is never written.
    pub(super) fn move_aside(&mut self) -> Result<()> {
        no_nested_checkout(&self.dir, ENTRIES).map_err(refused)?;
        let slot = self.kept_slot().map_err(refused)?;
        fs::rename(&self.dir, &slot)
            .map_err(|error| refused(format!("could not move it aside, {error}")))?;
        self.record_slot(&slot)
    }

    /// A folder can replace a checkout that was never cleaned up, or appear
    /// after a restore stopped between moving a leftover and writing the
    /// checkout. Handle those before the usual steps for each phase, which
    /// cover a path that is empty or holds this task's checkout.
    pub(super) async fn clear_restore_path(&mut self, input: &Value) -> Result<()> {
        if !self.known || absent(&self.dir) {
            return Ok(());
        }
        ensure!(
            self.dir.symlink_metadata()?.is_dir(),
            refused("it is not a folder")
        );
        if holds_checkout(&self.dir)? {
            self.registration()
                .map_err(|error| refused(format!("it holds another Git checkout, {error}")))?;
            return Ok(());
        }
        match self.marker.checkout_state.as_str() {
            "ready" | "removing" => {
                // Settle every other reason to refuse before the move.
                if let Some(registration) = self.stale_registration()? {
                    self.unchanged_index(&registration).await?;
                }
                let target = self.target().await?;
                if let Some(expected) = input["expected_head"].as_str() {
                    ensure!(expected == target, "checkout revision mismatch");
                }
                self.move_aside()
            }
            "initializing" => {
                ensure!(
                    self.stale_registration()?.is_none(),
                    refused("Git still registers an unfinished checkout there")
                );
                self.move_aside()
            }
            // `removed` and `queued` choose their commit first. Later phases
            // have a verified checkout and never restart from here.
            _ => Ok(()),
        }
    }

    /// The registration's index may hold the only copy of staged edits.
    async fn unchanged_index(&self, registration: &Path) -> Result<()> {
        ensure!(
            inside(registration, "index")?.is_file(),
            "missing worktree index"
        );
        git(
            &self.repo.base,
            &[
                "--git-dir",
                text(registration)?,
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
        .context("kept staged edits of the missing checkout")?;
        Ok(())
    }
}
