//! Close a finished task's checkout. Unsaved work goes to its wip branch
//! before the checkout does, and rebuildable files beside it go afterwards.
use super::{
    Jobs, Tree, checkout_row, creating, git, inside, other_checkouts, other_operation, read,
    revision, text,
};
use crate::{disk_cleanup::rebuildable, jobs::worktrees::kept};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};
use survey::{Place, shared_environment, survey};

mod survey;

const DEPTH: usize = 6;

/// Git drops its creation lock moments after writing the index. Nothing
/// else says whether that Git is still running, so allow it far longer.
const STALE_CREATION: Duration = Duration::from_secs(60 * 60);

/// Commits a checkout's own log may name before it is kept unread.
const LOGGED: usize = 500;

impl Jobs {
    /// `still_closed` answers from the newest task state. It is asked before
    /// any work, again once the work is saved and before scratch is cleared.
    /// A task reopened in between keeps its checkout and the saved copy.
    /// Each scratch folder asks once more just before it is deleted.
    pub async fn close_worktree(
        &self,
        input: &Value,
        still_closed: impl Fn() -> bool,
    ) -> Result<Value> {
        ensure!(input["release"] != true, "expected a closed task");
        self.close_checked(input, None, async || still_closed())
            .await
    }

    pub(crate) async fn close_checked(
        &self,
        input: &Value,
        relocation: Option<crate::jobs::Relocation<'_>>,
        still_closed: impl AsyncFn() -> bool,
    ) -> Result<Value> {
        let mut row = checkout_row(input)?;
        // Removal also reads the original detail, which was merged above.
        row["detail"] = Value::Null;
        let release = row["release"] == true;
        let authorized = match relocation {
            Some(target) => !release && row["left_behind"] == target.destination,
            None => {
                release == (row["task_closed"] == false)
                    && matches!(&row["left_behind"], Value::Null | Value::Bool(false))
            }
        };
        ensure!(authorized, "inconsistent checkout removal");
        row["task_closed"] = json!(!release);
        let mut claimed = self.claim_task(&row, false).await?;
        let tree = &mut claimed.tree;
        ensure!(tree.known, "unknown checkout");
        ensure!(
            row["busy"] != true && still_closed().await,
            "cleanup deferred"
        );
        ensure!(
            !crate::integrations::Integrations::pending_under(
                self.root.parent().context("missing fixture root")?,
                &tree.dir
            ),
            "pending file publication"
        );
        if matches!(tree.marker.checkout_state.as_str(), "ready" | "removing")
            && tree.dir.try_exists()?
        {
            // Git would wait on a pipe in place of one of its own files.
            ensure!(
                survey(&tree.registration()?, Place::Registration)?.is_some(),
                "kept a checkout with unexpected Git files"
            );
            ensure!(
                survey(&tree.dir, Place::Checkout)?.is_some(),
                "kept private or special files or another repository"
            );
            if tree.marker.checkout_state == "ready" {
                tree.finish_creation().await?;
            }
        }
        tree.remove_with(&row, relocation, async |dir| {
            ensure!(still_closed().await, "task reopened");
            ensure!(
                survey(dir, Place::Checkout)?.is_some(),
                "kept files added during cleanup"
            );
            Ok(())
        })
        .await?;
        // The checkout is already gone. Scratch that cannot be inspected
        // stays and must not turn the finished removal into a failure.
        let swept = if !release && relocation.is_none() && still_closed().await {
            tree.clear_scratch(&self.root, &still_closed)
                .await
                .unwrap_or_default()
        } else {
            Swept::default()
        };
        let mut answer = claimed.answer().await?;
        answer["scratch"] = json!({"caches":swept.caches, "checkouts":swept.checkouts});
        Ok(answer)
    }
}

#[derive(Default)]
struct Swept {
    caches: usize,
    checkouts: usize,
}

#[derive(Default)]
struct Scratch {
    /// Each rebuildable folder with the linked checkout that contains it.
    caches: Vec<(PathBuf, Option<PathBuf>)>,
    checkouts: Vec<PathBuf>,
}

impl Scratch {
    fn walk(&mut self, dir: &Path, owner: Option<&Path>, depth: usize) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !entry.file_type()?.is_dir()
                || name.eq_ignore_ascii_case(".git")
                || kept::reserved(name)
            {
                continue;
            }
            let path = entry.path();
            if rebuildable(&path) {
                self.caches.push((path, owner.map(Path::to_owned)));
                continue;
            }
            let owner = match path.join(".git").symlink_metadata() {
                Ok(meta) if meta.is_file() => {
                    self.checkouts.push(path.clone());
                    Some(path.as_path())
                }
                // A separate clone may hold the only copy of its history.
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => owner,
                Err(error) => return Err(error.into()),
            };
            if depth < DEPTH {
                self.walk(&path, owner, depth + 1)?;
            }
        }
        Ok(())
    }
}

/// Whether no other link has a checkout in this folder. Letter case is
/// ignored because some filesystems treat both spellings as one folder.
fn alone(root: &Path, link: &str, folder: &str) -> bool {
    let folder = folder.to_lowercase();
    other_checkouts(root, link).is_ok_and(|paths| {
        paths.iter().all(|path| {
            path.as_ref()
                .is_some_and(|path| !Path::new(&path.to_lowercase()).starts_with(&folder))
        })
    })
}

/// Whether a repository starts at this task folder or above it in the
/// workspace. Its tracked files would look like loose scratch.
fn in_repository(folder: &Path) -> bool {
    folder.ancestors().take(3).any(|dir| {
        !dir.join(".git")
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    })
}

/// No lock, or Git's creation lock left behind long ago. A lock set by a
/// person, a recent one and anything that is not a plain file all count.
fn unlocked(registration: &Path) -> Result<bool> {
    let lock = inside(registration, "locked")?;
    if !lock.try_exists()? {
        return Ok(true);
    }
    Ok(creating(registration)
        && lock
            .metadata()?
            .modified()?
            .elapsed()
            .is_ok_and(|age| age >= STALE_CREATION))
}

impl Tree {
    /// Look at an unregistered checkout of the same base with this link's
    /// checks. The borrowed record is never saved or used as its identity.
    fn beside(&self, dir: &Path) -> Result<Self> {
        Ok(Self {
            repo: self.repo.clone(),
            dir: dir.to_owned(),
            file: self.file.clone(),
            marker: read(&self.file)?.context("missing checkout record")?,
            known: false,
            recovery: None,
        })
    }

    /// Whether Git finished writing this checkout and nothing is under way
    /// in it. Without its index, every tracked file looks untracked.
    fn at_rest(&self, root: &Path, registration: &Path) -> Result<bool> {
        Ok(survey(registration, Place::Registration)?.is_some()
            && !other_operation(registration)?
            && !inside(registration, "MERGE_HEAD")?.try_exists()?
            && inside(registration, "index")?.is_file()
            && !crate::integrations::Integrations::pending_under(
                root.parent().context("missing fixture root")?,
                &self.dir,
            ))
    }

    /// Whether removing this checkout leaves every commit reachable. The
    /// source itself must have HEAD, since a fetched copy of its branch can
    /// outlive the branch. The checkout's log and private refs go with it.
    async fn published(&self, head: &str) -> Result<bool> {
        let missing = git(
            &self.repo.source,
            &[
                "rev-list",
                "--count",
                head,
                "--not",
                "--exclude=wip/*",
                "--branches",
            ],
        )
        .await?;
        let own_refs = git(
            &self.dir,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/worktree",
                "refs/bisect",
                "refs/rewritten",
            ],
        )
        .await?;
        if missing != "0" || !own_refs.is_empty() {
            return Ok(false);
        }
        let log = git(&self.dir, &["log", "-g", "--format=%H", "HEAD", "--"]).await?;
        let mut commits: BTreeSet<_> = log.lines().collect();
        commits.insert(head);
        if commits.len() > LOGGED {
            return Ok(false);
        }
        let mut args = vec!["rev-list", "--count"];
        args.extend(commits);
        args.extend(["--not", "--branches", "--remotes=origin"]);
        Ok(git(&self.dir, &args).await? == "0")
    }

    /// Remove an extra checkout that holds nothing unsaved, hidden from
    /// status, ignored or unpublished, and that stayed as it was meanwhile.
    async fn clear_checkout(
        &self,
        root: &Path,
        dir: &Path,
        permitted: &impl AsyncFn() -> bool,
    ) -> Result<bool> {
        let tree = self.beside(dir)?;
        let registration = tree.registration()?;
        // Look for pipes before Git reads any ignore file in the checkout.
        let Some(before) = survey(dir, Place::Checkout)? else {
            return Ok(false);
        };
        if !tree.at_rest(root, &registration)? || !unlocked(&registration)? {
            return Ok(false);
        }
        let head = git(dir, &["rev-parse", "HEAD"]).await?;
        revision(&head)?;
        let status = ["status", "--porcelain", "--untracked-files=all", "-z"];
        if !git(dir, &status).await?.is_empty()
            || !tree.ignored().await?.is_empty()
            || !tree.published(&head).await?
        {
            return Ok(false);
        }
        tree.verify_tracked_bytes(&head, &BTreeSet::new()).await?;
        if !permitted().await {
            return Ok(false);
        }
        tree.finish_creation().await?;
        if git(dir, &["rev-parse", "HEAD"]).await? != head
            || survey(dir, Place::Checkout)? != Some(before)
        {
            return Ok(false);
        }
        git(&self.repo.base, &["worktree", "remove", text(dir)?]).await?;
        Ok(true)
    }

    async fn clear_cache(
        &self,
        root: &Path,
        cache: &Path,
        owner: Option<&Path>,
        permitted: &impl AsyncFn() -> bool,
    ) -> Result<bool> {
        let Some(before) = survey(cache, Place::Cache)? else {
            return Ok(false);
        };
        if shared_environment(cache)? {
            return Ok(false);
        }
        if let Some(owner) = owner {
            let checkout = self.beside(owner)?;
            let registration = checkout.registration()?;
            if !checkout.at_rest(root, &registration)?
                || inside(&registration, "locked")?.try_exists()?
            {
                return Ok(false);
            }
            let name = text(cache.strip_prefix(owner)?)?;
            let literal = format!(":(literal){name}");
            // Files dropped from the index only are still tracked by HEAD.
            for args in [
                ["ls-files", "-z", "--", &literal],
                ["ls-tree", "-z", "HEAD", name],
            ] {
                if !checkout.paths(&args).await?.is_empty() {
                    return Ok(false);
                }
            }
        }
        if !permitted().await || survey(cache, Place::Cache)? != Some(before) {
            return Ok(false);
        }
        fs::remove_dir_all(cache)?;
        Ok(true)
    }

    /// Clear `tasks/<name>/` once no other link has a checkout in it. Notes,
    /// logs, unsaved checkouts and folders kept by a restore stay.
    async fn clear_scratch(
        &self,
        root: &Path,
        still_closed: &impl AsyncFn() -> bool,
    ) -> Result<Swept> {
        let mut swept = Swept::default();
        let mut parts = self.marker.path.split('/');
        let (Some("tasks"), Some(name), Some(_)) = (parts.next(), parts.next(), parts.next())
        else {
            return Ok(swept);
        };
        let relative = format!("tasks/{name}");
        let folder = inside(&self.repo.workspace, &relative)?;
        // Another repository's link takes none of the locks held here.
        let unshared = || alone(root, &self.marker.link_id, &relative);
        if name.starts_with('.') || !folder.is_dir() || in_repository(&folder) || !unshared() {
            return Ok(swept);
        }
        let permitted = async || still_closed().await && unshared();
        let mut scratch = Scratch::default();
        scratch.walk(&folder, None, 1)?;
        for (cache, owner) in &scratch.caches {
            if self
                .clear_cache(root, cache, owner.as_deref(), &permitted)
                .await
                .unwrap_or(false)
            {
                swept.caches += 1;
            }
        }
        // A checkout inside another one was found after it and goes first.
        for dir in scratch.checkouts.iter().rev() {
            if self
                .clear_checkout(root, dir, &permitted)
                .await
                .unwrap_or(false)
            {
                swept.checkouts += 1;
            }
        }
        // Succeeds only when nothing else is left.
        let _ = fs::remove_dir(&folder);
        Ok(swept)
    }
}
