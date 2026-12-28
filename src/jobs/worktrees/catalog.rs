//! Catalog writes use the same repository seals and exclusion as turn placement.
use super::{Jobs, Repository, git, inside, lock, other_operation, put_files, revision, text};
use crate::{catalog::Template, jobs::storage::ResourceLock};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(crate) struct Fixture {
    repo: Repository,
    _guard: ResourceLock,
}

impl Jobs {
    pub(crate) fn catalog_fixture(&self, name: &str) -> Result<Fixture> {
        let repo = Repository::new(&self.root, name)?;
        let guard = lock(&self.root, &format!("repository:{}", repo.name))?;
        Ok(Fixture {
            repo,
            _guard: guard,
        })
    }
}

fn contents(root: &Path, name: &str) -> Result<Option<String>> {
    let path = inside(root, name)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        path.is_file() && path.metadata()?.len() <= 1_000_000,
        "invalid catalog file"
    );
    Ok(Some(fs::read_to_string(path)?))
}

async fn main_branch(path: &Path) -> Result<()> {
    let git_dir = path.join(".git");
    ensure!(
        git(path, &["symbolic-ref", "HEAD"]).await? == "refs/heads/main"
            && !other_operation(&git_dir)?
            && !inside(&git_dir, "MERGE_HEAD")?.try_exists()?,
        "checkout cannot accept catalog changes"
    );
    Ok(())
}

// Stage only the managed paths. A separate commit can preserve an edited
// built-in file before its replacement, without touching other staged work.
async fn record(root: &Path, paths: &[&str], message: &str) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut add = vec!["--literal-pathspecs", "add", "-f", "--"];
    add.extend_from_slice(paths);
    git(root, &add).await?;
    let mut diff = vec![
        "--literal-pathspecs",
        "diff",
        "--cached",
        "--name-only",
        "--",
    ];
    diff.extend_from_slice(paths);
    if !git(root, &diff).await?.is_empty() {
        let mut commit = vec![
            "--literal-pathspecs",
            "commit",
            "--only",
            "-m",
            message,
            "--",
        ];
        commit.extend_from_slice(paths);
        git(root, &commit).await?;
    }
    Ok(())
}

impl Fixture {
    pub(crate) fn present(&self) -> Result<bool> {
        if !self.repo.base.try_exists()? {
            return Ok(false);
        }
        self.repo.verify_base()?;
        for file in ["AGENTS.md", "AGENT.md"] {
            if inside(&self.repo.base, file)?.is_file() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) async fn bootstrap(&self, seed: Option<&Template<'_>>) -> Result<bool> {
        if !self.repo.base.try_exists()? {
            if !self.repo.source.try_exists()? {
                let Some(template) = seed else {
                    return Ok(false);
                };
                ensure!(!self.repo.mirror.try_exists()?, "existing fixture history");
                let files = template.initial()?;
                // Validate the entire set before the first Git write.
                let probe = tempfile::tempdir_in(&self.repo.workspace)?;
                put_files(probe.path(), &files)?;
                self.repo.seed(&json!({"files":files})).await?;
            }
            self.repo.sync().await?;
        }
        self.present()
    }

    pub(crate) async fn refresh(&self, template: &Template<'_>) -> Result<(Value, Option<String>)> {
        if !self.repo.base.try_exists()? && !self.repo.source.try_exists()? {
            return Ok((Value::Null, None));
        }
        self.repo.catch_up().await?;
        let base = &self.repo.base;
        main_branch(base).await?;
        if !self.present()? || inside(base, "AGENT.md")?.is_file() {
            return Ok((Value::Null, None));
        }
        let plan = template.plan(|path| contents(base, path))?;
        if let Some(files) = plan.writes.as_object() {
            let save: Vec<_> = plan.preserve.iter().map(String::as_str).collect();
            record(base, &save, "Keep local instructions before refresh").await?;
            put_files(base, &plan.writes)?;
            let touched: Vec<_> = files.keys().map(String::as_str).collect();
            record(base, &touched, "Refresh synthetic template files").await?;
        }
        let head = if plan.changed {
            let head = git(base, &["rev-parse", "HEAD"]).await?;
            Some(revision(&head)?.to_owned())
        } else {
            None
        };
        Ok((plan.report, head))
    }

    pub(crate) async fn publish(&self, head: &str) -> Result<()> {
        self.repo.publish_main(head).await
    }
}

impl Repository {
    /// The fixture source is a normal working copy. Fetch the exact commit
    /// into it, then fast-forward a clean main branch under the repository lock.
    pub(super) async fn publish_main(&self, head: &str) -> Result<()> {
        self.publish_branch(head, "refs/heads/main").await
    }

    pub(super) async fn publish_branch(&self, head: &str, branch: &str) -> Result<()> {
        self.verify()?;
        let source = &self.source;
        main_branch(source).await?;
        ensure!(
            git(source, &["status", "--porcelain", "--ignored", "-z"])
                .await?
                .is_empty(),
            "source has local work"
        );
        ensure!(
            self.ancestor(revision(head)?, branch).await?,
            "commit no longer on its branch"
        );
        git(
            source,
            &[
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                text(&self.base)?,
                head,
            ],
        )
        .await?;
        git(
            source,
            &["merge", "--ff-only", "--no-overwrite-ignore", head],
        )
        .await?;
        self.sync().await?;
        let upstream = self
            .resolve("refs/remotes/origin/main")
            .await?
            .context("missing synchronized fixture")?;
        ensure!(self.ancestor(head, &upstream).await?, "commit unpublished");
        Ok(())
    }
}
