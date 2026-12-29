//! Local task lanes. Caller holds the repository lock. A successful open
//! returns both other locks so placement can retain them for the whole turn.
use super::{
    Repository, Tree, digest, directory, git, inside, key, lock, other_operation, plain_folder,
    revision, text,
};
use crate::jobs::storage::ResourceLock;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) mod departed;
mod snapshot;
use snapshot::Snapshot;

const CAP: usize = 30;
const GB: u64 = 1024 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct NoUpstream;

impl std::fmt::Display for NoUpstream {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("the checkout has no upstream to share between tasks")
    }
}

// Only main can have tracking configured in a sealed base. A deleted or
// never-fetched tracking ref differs from an unreadable Git repository.
pub(super) async fn upstream(repo: &Repository) -> Result<Option<String>> {
    if !repo.on_main().await? {
        return Ok(None);
    }
    let tracking = "refs/remotes/origin/main";
    let tip = repo.resolve(tracking).await?;
    ensure!(
        tip.is_some() || !inside(&repo.base.join(".git"), tracking)?.try_exists()?,
        "cannot read the session upstream"
    );
    Ok(tip)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Parking {
    data: Snapshot,
    oid: String,
    original: String,
    registration: String,
}

pub(super) struct Session {
    pub tree: Tree,
    pub guards: [ResourceLock; 2],
}

fn identity(dir: &Path) -> Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = dir.symlink_metadata()?;
        ensure!(meta.is_dir(), "invalid session directory");
        Ok(format!("{}-{}", meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        bail!("parking needs a stable directory identity")
    }
}

fn session_root(repo: &Repository) -> String {
    format!("sessions/{}", digest(&repo.name))
}

pub(super) fn reserved(marker: &super::Marker) -> bool {
    marker
        .path
        .starts_with(&format!("sessions/{}/", digest(&marker.repo)))
        || marker.branch.starts_with("tico-session/")
}

async fn claim(root: &Path, repo: Repository, task: &str) -> Result<Session> {
    key(task)?;
    let link = format!("session-{}", digest(&format!("{}:{task}", repo.name)));
    let path = format!("{}/{task}", session_root(&repo));
    let row = json!({
        "link_id": link, "task_id": task, "path": path, "branch": format!("tico-session/{task}")
    });
    let guards = [
        lock(root, &format!("link:{link}"))?,
        lock(root, &format!("worktree:{path}"))?,
    ];
    let tree = Tree::load(root, repo, &row).await?;
    Ok(Session { tree, guards })
}

fn busy(input: &Value, task: &str) -> bool {
    input["busy"] == true
        || input["active_tasks"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == task))
        || input["held_tasks"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == task))
}

async fn make_room(root: &Path, repo: &Repository, task: &str, input: &Value) -> Result<()> {
    let free = input["free_bytes"].as_u64().unwrap_or(u64::MAX);
    ensure!(
        free >= 5 * GB,
        "only {:.1} GB free, a new session worktree needs 5 GB",
        free as f64 / GB as f64
    );
    let cap = input["session_cap"].as_u64().unwrap_or(CAP as u64);
    ensure!((1..=CAP as u64).contains(&cap), "invalid session capacity");
    let mut candidates = Vec::new();
    for entry in fs::read_dir(directory(&repo.workspace, &session_root(repo))?)? {
        let entry = entry?;
        ensure!(entry.file_type()?.is_dir(), "unexpected session entry");
        let path = entry.path();
        let name = entry.file_name();
        let id = name.to_str().context("invalid session name")?;
        if id != task && key(id).is_ok() && fs::read_dir(&path)?.next().is_some() {
            candidates.push((entry.metadata()?.modified()?, id.to_owned()));
        }
    }
    if candidates.len() < cap as usize {
        return Ok(());
    }
    ensure!(
        candidates.len() == cap as usize,
        "already over session capacity"
    );
    candidates.sort();
    for (_, id) in candidates {
        if busy(input, &id) {
            continue;
        }
        let Ok(mut candidate) = claim(root, repo.clone(), &id).await else {
            continue;
        };
        if candidate.tree.marker.checkout_state == "ready"
            && candidate.tree.park(root, false).await.is_ok()
        {
            return Ok(());
        }
        // Never try a second removal after a partial evacuation.
        ensure!(
            candidate.tree.marker.parking.is_none(),
            "session parking needs recovery"
        );
    }
    bail!("no idle session worktree can be safely freed")
}

pub(super) async fn open(
    root: &Path,
    repo: Repository,
    task: &str,
    input: &Value,
) -> Result<Session> {
    repo.verify()?;
    let mut session = claim(root, repo, task).await?;
    let tree = &mut session.tree;
    // A session seen under multiple owners is never a departure candidate.
    if let Some(bot) = input["bot"]
        .as_str()
        .map(|name| name.trim_start_matches("bot:"))
        && key(bot).is_ok()
    {
        let owner = match &tree.marker.session_bot {
            Some(prior) if prior != bot => "",
            _ => bot,
        };
        if tree.marker.session_bot.as_deref() != Some(owner) {
            tree.marker.session_bot = Some(owner.into());
            if tree.known {
                super::save(&tree.file, &tree.marker)?;
            }
        }
    }
    if tree.marker.parking.is_some() {
        tree.resume_parking().await?;
    }
    if matches!(
        tree.marker.checkout_state.as_str(),
        "ready" | "initializing"
    ) && tree.dir.try_exists()?
    {
        tree.finish_creation().await?;
    }
    if tree.marker.checkout_state == "ready" {
        if tree.dir.try_exists()? {
            tree.verify().await?;
            return Ok(session);
        }
        // A normal Git worktree removal preserves its branch. Only a prior
        // session registration proves we own this name. Keep the private tip
        // as the copy source, even if the remote has advanced since then.
        ensure!(
            tree.known && tree.stale_registration()?.is_none(),
            "missing session still has a Git registration"
        );
        let tip = tree
            .repo
            .resolve(&tree.session_branch())
            .await?
            .context("missing session branch")?;
        ensure!(
            tree.repo.ancestor(&tree.marker.expected_head, &tip).await?,
            "session branch no longer descends from its recorded checkout"
        );
        tree.marker.expected_head = tip.clone();
        tree.marker.checkout_target = tip;
        tree.transition("initializing")?;
    }
    match tree.marker.checkout_state.as_str() {
        "parked" => {
            tree.check_archive().await?;
            make_room(root, &tree.repo, task, input).await?;
            tree.restore_session().await?;
        }
        "queued" | "removed" => {
            let target = upstream(&tree.repo).await?.context(NoUpstream)?;
            ensure!(
                tree.repo.resolve(&tree.session_branch()).await?.is_none(),
                "unowned session branch"
            );
            if tree.dir.try_exists()? {
                ensure!(
                    fs::read_dir(&tree.dir)?.next().is_none(),
                    "occupied session path"
                );
                fs::remove_dir(&tree.dir)?;
            }
            make_room(root, &tree.repo, task, input).await?;
            tree.marker.expected_head = target.clone();
            tree.marker.checkout_target = target;
            tree.transition("initializing")?;
            super::turn::copying::bounded(tree, input).await?;
        }
        "initializing" | "checkout_ready" => {
            if !tree.dir.try_exists()? {
                make_room(root, &tree.repo, task, input).await?;
            }
            super::turn::copying::bounded(tree, input).await?;
        }
        _ => bail!("unfinished session checkout"),
    }
    Ok(session)
}

pub(super) async fn operate(
    root: &Path,
    repo: Repository,
    operation: &str,
    input: &Value,
) -> Result<Value> {
    let task = input["task_id"].as_str().context("missing session task")?;
    let session = if operation == "session_open" {
        open(root, repo, task, input).await?
    } else {
        ensure!(!busy(input, task), "session busy");
        let mut session = claim(root, repo, task).await?;
        if operation == "session_moved" {
            ensure!(
                input["assigned_here"] == false
                    && input["shared_here"] == false
                    && input["held_open"] == false,
                "session still in use"
            );
            session.tree.check_age()?;
        }
        session
            .tree
            .park(root, operation == "session_prune")
            .await?;
        session
    };
    session.tree.inspect().await
}

impl Tree {
    fn session_branch(&self) -> String {
        format!("refs/heads/{}", self.marker.branch)
    }

    fn archive_ref(&self) -> String {
        format!("refs/tico/session-wip/{}", self.marker.task_id)
    }

    fn last_use(&self) -> Result<std::time::SystemTime> {
        let admin = self.registration()?;
        let mut latest = self.dir.metadata()?.modified()?;
        for name in ["index", "logs/HEAD"] {
            latest = latest.max(inside(&admin, name)?.metadata()?.modified()?);
        }
        Ok(latest)
    }

    fn check_age(&self) -> Result<()> {
        ensure!(
            self.last_use()?.elapsed()? >= Duration::from_secs(86400),
            "recent session activity"
        );
        Ok(())
    }

    fn idle(&self, root: &Path) -> Result<PathBuf> {
        let admin = self.registration()?;
        ensure!(
            !other_operation(&admin)?
                && !inside(&admin, "locked")?.try_exists()?
                && !inside(&admin, "MERGE_HEAD")?.try_exists()?
                && inside(&admin, "index")?.is_file(),
            "busy session metadata"
        );
        ensure!(
            !crate::integrations::Integrations::pending_under(
                root.parent().context("missing fixture root")?,
                &self.dir
            ),
            "pending file publication"
        );
        Ok(admin)
    }

    async fn save_session(&mut self, root: &Path, prune: bool) -> Result<()> {
        ensure!(
            self.known && self.marker.checkout_state == "ready" && self.marker.parking.is_none(),
            "session not ready"
        );
        self.finish_creation().await?;
        let admin = self.idle(root)?;
        let original = identity(&self.dir)?;
        let data = Snapshot::capture(self).await?;
        let head = data.head.clone();
        if prune {
            ensure!(data.clean(self).await?, "unsaved work in session");
            let main = self
                .source_head("refs/heads/main")
                .await?
                .context("missing main")?;
            ensure!(
                self.repo.ancestor(&head, &main).await?,
                "unpublished session"
            );
        }
        let reference = self.archive_ref();
        ensure!(
            self.repo.resolve(&reference).await?.is_none(),
            "existing session backup"
        );
        let oid = data.archive(self).await?;
        self.marker.parking = Some(Parking {
            data,
            oid: oid.clone(),
            original,
            registration: identity(&admin)?,
        });
        self.transition("parking")?;
        git(&self.repo.base, &["update-ref", &reference, &oid, ""]).await?;
        Ok(())
    }

    async fn park(&mut self, root: &Path, prune: bool) -> Result<()> {
        self.park_with(root, prune, |from, to| Ok(fs::rename(from, to)?))
            .await
    }

    async fn park_with(
        &mut self,
        root: &Path,
        prune: bool,
        move_dir: impl FnOnce(&Path, &Path) -> Result<()>,
    ) -> Result<()> {
        self.save_session(root, prune).await?;
        let parking = self.check_archive().await?;
        let head = parking.data.head.clone();
        let original = parking.original.clone();
        // A stopped process can leave the original in this unique slot.
        // Never sweep slots found at startup or reuse a recorded name.
        let slots = directory(&self.repo.workspace, ".session-parking")?;
        let slot = slots.join(uuid::Uuid::new_v4().to_string());
        // Compare across the final capture as well as the move. A writer
        // with an open file can change it even after the parent is renamed.
        let before = snapshot::fingerprint(&self.dir, &original).await?;
        ensure!(
            !slot.try_exists()?
                && identity(&self.dir)? == original
                && identity(&self.idle(root)?)? == parking.registration
                && Snapshot::capture(self).await? == parking.data,
            "session ownership changed"
        );
        if let Err(error) = move_dir(&self.dir, &slot) {
            // Keep the checkout in place. Recovery compares its bytes to the
            // archive before retiring the provisional marker.
            self.resume_parking().await?;
            return Err(error);
        }
        self.finish_park().await?;
        if identity(&slot)? == original {
            ensure!(
                snapshot::fingerprint(&slot, &original).await? == before,
                "session changed during parking, retained in .session-parking"
            );
            plain_folder(&slot)?;
            ensure!(identity(&slot)? == original, "parked directory replaced");
            fs::remove_dir_all(&slot)?;
        } else {
            // No authority over the replacement or its missing predecessor.
            ensure!(!prune, "parked directory replaced");
        }
        if prune {
            self.transition("pruning")?;
            git(
                &self.repo.base,
                &["update-ref", "-d", &self.session_branch(), &head],
            )
            .await?;
            self.retire("removed", false).await?;
        }
        Ok(())
    }

    async fn check_archive(&self) -> Result<&Parking> {
        let parking = self
            .marker
            .parking
            .as_ref()
            .context("missing parking record")?;
        ensure!(
            self.repo.resolve(&self.archive_ref()).await?.as_deref()
                == Some(revision(&parking.oid)?)
                && self.repo.resolve(&self.session_branch()).await?.as_deref()
                    == Some(revision(&parking.data.head)?),
            "session backup or branch changed"
        );
        Ok(parking)
    }

    async fn finish_park(&mut self) -> Result<()> {
        let parking = self.check_archive().await?;
        ensure!(!self.dir.try_exists()?, "session reappeared");
        if let Some(admin) = self.stale_registration()? {
            ensure!(
                identity(&admin)? == parking.registration,
                "registration replaced"
            );
            ensure!(
                inside(&admin, "index")?.is_file()
                    && git(&self.repo.base, &["--git-dir", text(&admin)?, "write-tree"]).await?
                        == parking.data.index,
                "parked session index changed"
            );
            git(&self.repo.base, &["worktree", "remove", text(&self.dir)?]).await?;
            ensure!(!admin.try_exists()?, "stale session registration");
        }
        self.transition("parked")
    }

    async fn retire(&mut self, phase: &str, keep: bool) -> Result<()> {
        let parking = self
            .marker
            .parking
            .as_ref()
            .context("missing parking record")?;
        let reference = self.archive_ref();
        let base = &self.repo.base;
        if keep {
            let recovery = format!("refs/tico/session-recovery/{}", self.marker.task_id);
            if self.repo.resolve(&recovery).await?.as_ref() != Some(&parking.oid) {
                git(base, &["update-ref", &recovery, &parking.oid, ""]).await?;
            }
        }
        if self.repo.resolve(&reference).await?.is_some() {
            git(base, &["update-ref", "-d", &reference, &parking.oid]).await?;
        }
        self.marker.parking = None;
        self.transition(phase)
    }

    async fn resume_parking(&mut self) -> Result<()> {
        if self.dir.try_exists()? {
            self.verify().await?;
            let parking = self
                .marker
                .parking
                .as_ref()
                .context("missing parking record")?;
            let same = Snapshot::capture(self)
                .await
                .is_ok_and(|s| s == parking.data);
            // The directory may have been replaced or edited. Never replay
            // over it, even after someone removes the conflicting file.
            return self.retire("ready", !same).await;
        }
        if self.marker.checkout_state == "parking" {
            self.finish_park().await?;
        } else if self.marker.checkout_state == "pruning" {
            if self.repo.resolve(&self.session_branch()).await?.is_none() {
                self.retire("removed", false).await?;
            } else {
                self.transition("parked")?;
            }
        }
        Ok(())
    }

    async fn restore_session(&mut self) -> Result<()> {
        let parking = self.check_archive().await?;
        ensure!(!self.dir.try_exists()?, "session restore path occupied");
        git(
            &self.repo.base,
            &[
                "worktree",
                "add",
                "--no-checkout",
                text(&self.dir)?,
                &self.marker.branch,
            ],
        )
        .await?;
        if let Err(error) = parking.data.restore(self).await {
            self.retire("ready", true).await?;
            return Err(error);
        }
        self.retire("ready", false).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{Checkouts, Jobs};

    #[cfg(unix)]
    #[tokio::test]
    async fn parking_only_removes_the_unchanged_original() -> Result<()> {
        for change in ["none", "replace", "same-size", "ignored"] {
            let temporary = tempfile::tempdir()?;
            let jobs = Jobs::new(temporary.path())?;
            let row = json!({"repo":"team/project", "task_id":"task",
                "files":{"a":"original", ".gitignore":"/target/\n"}});
            for op in ["seed", "sync", "session_open"] {
                jobs.worktree(op, &row).await?;
            }
            let repo = Repository::new(&jobs.root, "team/project")?;
            let mut session = claim(&jobs.root, repo, "task").await?;
            let tree = &mut session.tree;
            let link = fs::read(tree.dir.join(".git"))?;
            let mut parked = None;
            let result = tree
                .park_with(&jobs.root, false, |from, to| {
                    fs::rename(from, to)?;
                    match change {
                        "replace" => {
                            fs::rename(to, to.with_file_name("aside"))?;
                            fs::create_dir(to)?;
                            fs::write(to.join("draft"), "replacement")?;
                        }
                        "same-size" => fs::write(to.join("a"), "modified")?,
                        "ignored" => {
                            fs::create_dir(to.join("target"))?;
                            fs::write(to.join("target/late"), "draft")?;
                        }
                        _ => {}
                    }
                    parked = Some(to.to_path_buf());
                    Ok(())
                })
                .await;
            let slot = parked.context("checkout did not move")?;
            assert!(!tree.dir.try_exists()?);
            assert_eq!(tree.marker.checkout_state, "parked");
            match change {
                "none" => {
                    result?;
                    assert!(!slot.try_exists()?);
                }
                "replace" => {
                    result?;
                    assert_eq!(fs::read(slot.with_file_name("aside").join(".git"))?, link);
                    assert_eq!(fs::read_to_string(slot.join("draft"))?, "replacement");
                }
                _ => {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("changed during parking")
                    );
                    let (path, expected) = if change == "ignored" {
                        ("target/late", "draft")
                    } else {
                        ("a", "modified")
                    };
                    assert_eq!(fs::read_to_string(slot.join(path))?, expected);
                    tree.check_archive().await?;
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_parking_preserves_live_edits_or_restores_a_missing_tree() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let jobs = Jobs::new(temporary.path())?;
        let row = json!({"repo":"team/project", "task_id":"task", "files":{"a":"original"}});
        for op in ["seed", "sync", "session_open"] {
            jobs.worktree(op, &row).await?;
        }
        let start = || async {
            let repo = Repository::new(&jobs.root, "team/project")?;
            let mut session = claim(&jobs.root, repo, "task").await?;
            session.tree.save_session(&jobs.root, false).await
        };
        let repo = Repository::new(&jobs.root, "team/project")?;
        let path = claim(&jobs.root, repo.clone(), "task").await?.tree.dir;
        fs::write(path.join("draft"), "safe")?;
        fs::write(path.join("a"), "edited")?;
        start().await?;
        jobs.worktree("session_open", &row).await?;
        assert!(repo.resolve("refs/tico/session-wip/task").await?.is_none());
        assert_eq!(fs::read_to_string(path.join("draft"))?, "safe");

        start().await?;
        let parked = repo.workspace.join(".partial-slot");
        fs::rename(&path, &parked)?;
        fs::remove_file(parked.join(".git"))?;
        fs::remove_file(parked.join("draft"))?;
        fs::write(parked.join("replacement"), "untouched")?;
        Jobs::new(temporary.path())?
            .worktree("session_open", &row)
            .await?;
        assert_eq!(fs::read_to_string(path.join("draft"))?, "safe");
        assert_eq!(fs::read_to_string(path.join("a"))?, "edited");
        assert_eq!(fs::read_to_string(parked.join("replacement"))?, "untouched");
        assert!(repo.resolve("refs/tico/session-wip/task").await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn task_lane_holds_its_checkout_and_rejects_mismatched_identity() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let jobs = Jobs::new(root)?;
        let turns = Checkouts::default();
        let row = json!({"repo":"team/project", "task_id":"first", "files":{"a":"data"}});
        jobs.worktree("seed", &row).await?;
        let mut attempt = json!({
            "bot":"owner", "config":{"repo":"team/project"}, "session_cap":1,
            "task":{"id":"first"}, "lane":"task:first"
        });
        let live = turns.prepare(root, &attempt).await?.unwrap();
        assert_eq!(
            git(&live.directory, &["branch", "--show-current"]).await?,
            "tico-session/first"
        );
        assert!(jobs.worktree("session_prune", &row).await.is_err());
        attempt["lane"] = json!("task:next");
        assert!(turns.prepare(root, &attempt).await.is_err());
        attempt["task"]["id"] = json!("next");
        assert!(turns.prepare(root, &attempt).await.is_err());
        let old = live.directory.clone();
        drop(live);
        let next = turns.prepare(root, &attempt).await?.unwrap();
        assert!(next.directory.is_dir() && !old.exists());
        drop(next);
        attempt["personal"] = json!(true);
        let personal = turns.prepare(root, &attempt).await?.unwrap();
        assert_eq!(
            git(&personal.directory, &["branch", "--show-current"]).await?,
            "main"
        );
        Ok(())
    }
}
