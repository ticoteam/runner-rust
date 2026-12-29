//! A tidy pass owns a disposable clone. Even cancellation drops its files
//! without resetting a persistent checkout or moving a shared branch.
use super::{Repository, git, revision};
use crate::jobs::repositories::text;
use anyhow::{Result, ensure};
use std::path::Path;
use tempfile::TempDir;

pub(in crate::jobs::worktrees) struct Pass {
    copy: TempDir,
    repo: Repository,
    config: String,
    start: String,
}

impl Pass {
    pub(in crate::jobs::worktrees) async fn open(repo: Repository, task: &str) -> Result<Self> {
        repo.verify_source()?;
        let copy = tempfile::tempdir_in(&repo.workspace)?;
        let dir = copy.path();
        git(
            dir,
            &[
                "clone",
                "--no-local",
                "--template=",
                "--single-branch",
                "--branch=main",
                text(&repo.source)?,
                ".",
            ],
        )
        .await?;
        let start = git(dir, &["rev-parse", "origin/main"]).await?;
        revision(&start)?;
        // The tracking snapshot is sufficient. No remote in a pass should
        // be able to send even a new branch back to the source.
        git(dir, &["remote", "set-url", "origin", "."]).await?;
        git(
            dir,
            &[
                "switch",
                "--create",
                &format!("tico-session/{task}"),
                "--track",
                "origin/main",
            ],
        )
        .await?;
        let (_, config) = repo.configuration(dir)?;
        Ok(Self {
            copy,
            repo,
            config,
            start,
        })
    }

    pub(in crate::jobs::worktrees) fn directory(&self) -> &Path {
        self.copy.path()
    }

    pub(in crate::jobs::worktrees) async fn changes(&self) -> Result<Vec<String>> {
        let dir = self.directory();
        ensure!(
            self.repo.configuration(dir)?.1 == self.config,
            "memory pass configuration changed"
        );
        let range = format!("{}..HEAD", self.start);
        let commits = git(dir, &["log", "--format=%h", &range]).await?;
        let status = git(
            dir,
            &["status", "--porcelain", "-z", "-uall", "--no-renames"],
        )
        .await?;
        Ok(commits
            .lines()
            .map(|sha| format!("commit {sha}"))
            .chain(
                status
                    .split_terminator('\0')
                    .filter_map(|row| row.get(3..))
                    .map(str::to_owned),
            )
            .collect())
    }
}
