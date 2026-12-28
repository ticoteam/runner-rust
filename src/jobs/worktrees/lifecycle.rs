use super::{
    Jobs, Marker, Repository, Tree, backup, directory, git, inside, key, lock, other_operation,
    read, retired, revision, save, session, text,
};
use crate::jobs::storage::ResourceLock;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

mod attached;
mod closing;
mod reserved;

/// One registered task checkout with the locks every operation on it takes.
struct Claimed {
    tree: Tree,
    stamped: bool,
    _guards: [ResourceLock; 3],
}

impl Claimed {
    async fn answer(&mut self) -> Result<Value> {
        let result = self.tree.inspect().await;
        if self.tree.known {
            self.tree
                .record_inspection(result.as_ref().ok(), self.stamped)?;
        }
        result
    }
}

impl Jobs {
    async fn claim_task(&self, row: &Value, recover: bool) -> Result<Claimed> {
        let name = row["repo"]
            .as_str()
            .context("local repository name required")?;
        let task = key(row["task_id"].as_str().context("missing checkout task")?)?;
        let link = key(row["link_id"]
            .as_str()
            .or_else(|| row["id"].as_str())
            .unwrap_or(task))?;
        let repo = Repository::new(&self.root, name)?;
        let repository = lock(&self.root, &format!("repository:{}", repo.name))?;
        repo.verify()?;
        let link = lock(&self.root, &format!("link:{link}"))?;
        let recovery = if recover {
            retired::request(row)?
        } else {
            None
        };
        let mut tree = Tree::load_for(&self.root, repo, row, recovery).await?;
        let path = lock(&self.root, &format!("worktree:{}", tree.marker.path))?;
        ensure!(
            !session::reserved(&tree.marker),
            "reserved session checkout"
        );
        if tree.known && backup::absorb(&self.root, &mut tree.marker) {
            save(&tree.file, &tree.marker)?;
        }
        let stamped = tree.marker.report.stamp(row);
        Ok(Claimed {
            tree,
            stamped,
            _guards: [repository, link, path],
        })
    }
}

/// Hub rows carry the checkout proof in their detail. Lift those fields so
/// that loading a registration compares each one with the local record.
fn checkout_row(input: &Value) -> Result<Value> {
    ensure!(input.is_object(), "expected a checkout record");
    let detail = match &input["detail_json"] {
        Value::String(raw) if !raw.is_empty() => {
            serde_json::from_str(raw).context("invalid checkout detail")?
        }
        object @ Value::Object(_) => object.clone(),
        _ => input["detail"].clone(),
    };
    let mut row = input.clone();
    for field in [
        "checkout_state",
        "checkout_target",
        "expected_base",
        "expected_head",
        "left_behind",
        "setup_pending",
    ] {
        if let Some(value) = detail.get(field).filter(|value| !value.is_null()) {
            row[field] = value.clone();
        }
    }
    Ok(row)
}

/// Workspace paths held by other links. None stands for a record that cannot
/// be read, whose path is therefore unknown.
fn other_checkouts(root: &Path, link: &str) -> Result<Vec<Option<String>>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory(root, "links")?)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        match read::<Marker>(&path) {
            Ok(Some(marker)) => {
                if marker.link_id != link
                    && !matches!(marker.checkout_state.as_str(), "queued" | "removed")
                {
                    paths.push(Some(marker.path));
                }
            }
            _ => paths.push(None),
        }
    }
    Ok(paths)
}

/// Whether Git still holds the lock it keeps while writing a new worktree.
/// Anything but a small regular file is read as no such lock, without
/// opening it, since a named pipe there would never answer.
fn creating(registration: &Path) -> bool {
    inside(registration, "locked").is_ok_and(|file| {
        file.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() <= 64)
            && fs::read_to_string(&file).is_ok_and(|reason| reason.trim() == "initializing")
    })
}

impl Tree {
    /// Git writes the index after the files, then drops its creation lock.
    /// Only that last step may be completed here. An earlier stop leaves
    /// files that cannot be told apart from someone's edits.
    pub(super) async fn finish_creation(&self) -> Result<()> {
        let registration = self.registration()?;
        if !creating(&registration) {
            return Ok(());
        }
        ensure!(
            inside(&registration, "index")?.is_file(),
            "kept a checkout that never finished"
        );
        ensure!(
            !inside(&registration, "index.lock")?.try_exists()?,
            "kept a stopped checkout that still has an index lock"
        );
        git(&self.repo.base, &["worktree", "unlock", text(&self.dir)?]).await?;
        Ok(())
    }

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
