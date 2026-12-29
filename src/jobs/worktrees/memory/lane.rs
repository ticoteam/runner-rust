//! Publication of the private, runner-created session branch. Registered
//! project worktrees have their own branch policy and never enter this path.
use super::{
    MergeRules, Tree, apply_update, available, check_collisions, commit, git, git_status,
    prepare_update,
    publication::{MAIN, push},
    revision, text,
};
use crate::jobs::storage::lock;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, path::Path};

impl Tree {
    pub(in crate::jobs::worktrees) async fn finish_session(
        &self,
        run: &str,
        remember: bool,
    ) -> Result<()> {
        crate::hub::segment(run)?;
        let root = self.repo.workspace.parent().context("missing jobs root")?;
        let resource = format!("repository:{}", self.repo.name);
        let _guard = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match lock(root, &resource) {
                    Err(e)
                        if matches!(
                            e.downcast_ref::<std::fs::TryLockError>(),
                            Some(std::fs::TryLockError::WouldBlock)
                        ) =>
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                    result => break result,
                }
            }
        })
        .await??;
        self.repo.verify()?;
        self.verify().await?;
        let admin = self.registration()?;
        available(&admin)?;
        if remember {
            commit(&self.dir, &admin, run).await?;
        }
        let Some(head) = self.prepare_session(run).await? else {
            return Ok(());
        };
        self.send_session(run, head).await
    }

    async fn send_session(&self, run: &str, mut head: String) -> Result<()> {
        let receiver = self.repo.memory_receiver().await?;
        if !push(&self.dir, receiver.path(), &head).await? {
            let Some(updated) = self.prepare_session(run).await? else {
                return Ok(());
            };
            head = updated;
            ensure!(
                push(&self.dir, receiver.path(), &head).await?,
                "session push retry refused"
            );
        }
        ensure!(self.verify().await? == head, "session changed");
        let branch = format!("refs/heads/{}", self.marker.branch);
        self.repo.publish_branch(&head, &branch).await
    }

    async fn prepare_session(&self, run: &str) -> Result<Option<String>> {
        let head = self.verify().await?;
        available(&self.registration()?)?;
        let incoming = self.source_head(MAIN).await?.context("no source main")?;
        if self.repo.ancestor(&head, &incoming).await? {
            if head != incoming {
                self.catch_up().await?;
            }
            return Ok(None);
        }
        let range = format!("{incoming}..{head}");
        let commits = git(&self.dir, &["rev-list", "--reverse", &range]).await?;
        ensure!(commits.lines().count() <= 128, "session history too large");
        let clean = tracked_clean(&self.dir).await?;
        let linear = git(&self.dir, &["rev-list", "--merges", &range])
            .await?
            .is_empty();
        let replay = clean && linear;
        let prepared = self
            .inspect_session(&head, &incoming, &commits, replay.then_some(run))
            .await?;
        let target = if replay {
            check_collisions(&self.dir, &head, &prepared).await?;
            prepared
        } else if self.repo.ancestor(&incoming, &head).await? {
            head.clone()
        } else {
            prepare_update(&self.repo, &self.dir, &head, incoming).await?
        };
        ensure!(self.verify().await? == head, "session changed");
        available(&self.registration()?)?;
        if target != head {
            if replay {
                ensure!(tracked_clean(&self.dir).await?, "session edited");
                git(&self.dir, &["reset", "--keep", &target]).await?;
            } else {
                apply_update(&self.dir, &target).await?;
            }
        }
        ensure!(self.verify().await? == target, "session update failed");
        Ok(Some(target))
    }

    // Build the whole linear history on an isolated index and working tree.
    // A conflicted pick, rejected file or failed commit leaves the original
    // branch intact. Dirty or merged histories are checked without rewriting.
    async fn inspect_session(
        &self,
        head: &str,
        incoming: &str,
        commits: &str,
        stamp: Option<&str>,
    ) -> Result<String> {
        let copy = tempfile::tempdir_in(&self.repo.workspace)?;
        let dir = copy.path();
        git(dir, &["init", "--template=", "--initial-branch=review"]).await?;
        fetch(dir, &self.repo.base, head).await?;
        fetch(dir, &self.repo.source, incoming).await?;
        git(dir, &["switch", "--detach", incoming]).await?;
        let rules = MergeRules::new(&self.repo)?;
        for oid in commits.lines() {
            revision(oid)?;
            if stamp.is_some() {
                let (status, _) = git_status(
                    dir,
                    &["-c", &rules.option, "cherry-pick", "--no-commit", oid],
                )
                .await?;
                if !status.success() {
                    let conflicts = git(dir, &["diff", "--diff-filter=U", "--name-only"]).await?;
                    anyhow::bail!("session commits conflict with source in {conflicts}");
                }
            } else {
                git(dir, &["switch", "--detach", oid]).await?;
            }
            let names = git(
                dir,
                &[
                    "diff-tree",
                    "--root",
                    "-m",
                    "-r",
                    "--no-commit-id",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    oid,
                ],
            )
            .await?;
            let paths: BTreeSet<_> = names.split_terminator('\0').map(str::to_owned).collect();
            if !paths.is_empty() {
                Tree::validate_files(dir, &paths)?;
            }
            if let Some(run) = stamp {
                git(
                    dir,
                    &[
                        "-c",
                        "trailer.ifexists=doNothing",
                        "commit",
                        "--allow-empty",
                        "-C",
                        oid,
                        "--trailer",
                        &format!("Tico-Run: {run}"),
                    ],
                )
                .await?;
            }
        }
        if stamp.is_none() {
            return Ok(head.to_owned());
        }
        let target = git(dir, &["rev-parse", "HEAD"]).await?;
        fetch(&self.dir, dir, &target).await?;
        Ok(target)
    }
}

async fn tracked_clean(dir: &Path) -> Result<bool> {
    Ok(git(dir, &["status", "--porcelain", "--untracked-files=no"])
        .await?
        .is_empty())
}

async fn fetch(dir: &Path, from: &Path, oid: &str) -> Result<()> {
    git(
        dir,
        &[
            "fetch",
            "--no-write-fetch-head",
            "--no-tags",
            text(from)?,
            revision(oid)?,
        ],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{Jobs, repositories::Repository, worktrees::session};
    use serde_json::{Value, json};
    use std::fs;

    #[tokio::test]
    async fn task_lane_replays_two_commits_retries_a_race_and_keeps_the_run() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let jobs = Jobs::new(temp.path())?;
        let repo = Repository::new(&jobs.root, "demo/session")?;
        repo.seed(&json!({"files":{"instructions":"start"}}))
            .await?;
        repo.sync().await?;
        let start = git(&repo.base, &["rev-parse", "HEAD"]).await?;
        let empty = Value::Null;
        let open = || session::open(&jobs.root, repo.clone(), "issue", &empty);
        let first = open().await?;
        let path = first.tree.dir.clone();
        drop(first);
        let active = open().await?;
        let tree = &active.tree;
        assert_eq!(path, tree.dir);
        assert_eq!(
            git(&path, &["branch", "--show-current"]).await?,
            "tico-session/issue"
        );
        fs::write(path.join("code"), "work")?;
        git(&path, &["add", "code"]).await?;
        git(&path, &["commit", "-m", "Task work"]).await?;
        fs::create_dir(path.join("memory"))?;
        fs::write(path.join("memory/note"), "lesson")?;
        repo.seed(&json!({"files":{"other":"first writer"}}))
            .await?;
        assert!(commit(&path, &tree.registration()?, "original").await?);
        let first_tip = tree.prepare_session("original").await?.unwrap();
        assert_eq!(fs::read_to_string(path.join("other"))?, "first writer");
        let race = repo.seed(&json!({"files":{"third":"next writer"}})).await?;
        tree.send_session("later", first_tip).await?;
        let tip = tree.verify().await?;
        assert_eq!(git(&repo.source, &["rev-parse", "HEAD"]).await?, tip);
        assert_eq!(git(&repo.mirror, &["rev-parse", MAIN]).await?, tip);
        assert_eq!(
            git(&path, &["rev-parse", "HEAD~2"]).await?,
            race["revision"].as_str().unwrap()
        );
        let range = format!("{start}..HEAD");
        let log = git(&path, &["log", "--format=%B", &range]).await?;
        assert_eq!(log.matches("Tico-Run: original").count(), 2);
        assert!(!log.contains("Tico-Run: later"));
        assert!(log.contains("Task work\n\nTico-Run: original"));
        assert!(log.contains("Memory from run original"));
        assert_eq!(fs::read_to_string(path.join("third"))?, "next writer");
        assert_eq!(fs::read_to_string(repo.source.join("code"))?, "work");
        assert_eq!(
            fs::read_to_string(repo.source.join("memory/note"))?,
            "lesson"
        );
        assert!(tree.prepare_session("again").await?.is_none());
        drop(active);
        let row = json!({"repo":repo.name,"task_id":"issue"});
        jobs.worktree("session_prune", &row).await?;
        assert!(!path.try_exists()?);
        assert!(
            repo.resolve("refs/heads/tico-session/issue")
                .await?
                .is_none()
        );
        Ok(())
    }
}
