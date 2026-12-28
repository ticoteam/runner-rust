//! Borrowed checkouts use the sealed local fixture matching the offered name.
//! A probe must never advance, reset or publish an existing checkout.
use super::{Jobs, inside, lock, process::git, repositories::Repository};
use anyhow::{Result, ensure};

mod recovery;

impl Repository {
    /// Return the observed revision and whether it can carry a ticket. Seals
    /// bind origin to this fixture's mirror, even for an adopted checkout.
    /// The caller holds the repository lock.
    pub(super) async fn burst_state(&self) -> Result<(String, bool)> {
        self.verify()?;
        let base = &self.base;
        ensure!(
            inside(base, "AGENTS.md")?.is_file() || inside(base, "AGENT.md")?.is_file(),
            "missing bot instructions"
        );
        let revision = git(base, &["rev-parse", "HEAD"]).await?;
        if !git(base, &["status", "--porcelain", "-z"])
            .await?
            .is_empty()
        {
            return Ok((revision, false));
        }
        let private = git(
            base,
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
        Ok((revision, private == "0"))
    }
}

impl Jobs {
    pub(crate) async fn fetch_burst(&self, name: &str) -> Result<()> {
        let repo = Repository::new(&self.root, name)?;
        let _guard = lock(&self.root, &format!("repository:{}", repo.name))?;
        if !repo.base.try_exists()? {
            repo.sync().await?;
        }
        Ok(())
    }

    pub(crate) async fn burst_state(&self, name: &str) -> Result<(String, bool)> {
        let repo = Repository::new(&self.root, name)?;
        let _guard = lock(&self.root, &format!("repository:{}", repo.name))?;
        repo.burst_state().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[tokio::test]
    async fn unpublished_heads_backup_refs_and_changed_origins_do_not_qualify() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let jobs = Jobs::new(dir.path())?;
        let name = "fixture/borrowed";
        let input = json!({"repo":name,"files":{"AGENTS.md":"a synthetic bot"}});
        jobs.worktree("seed", &input).await?;
        jobs.fetch_burst(name).await?;
        assert!(jobs.burst_state(name).await?.1);
        let base = Repository::new(&jobs.root, name)?.base;
        git(&base, &["commit", "--allow-empty", "-m", "local"]).await?;
        let local = git(&base, &["rev-parse", "HEAD"]).await?;
        jobs.fetch_burst(name).await?;
        assert_eq!(jobs.burst_state(name).await?, (local, false));
        let backup = "refs/remotes/origin/wip/backup";
        git(&base, &["update-ref", backup, "HEAD"]).await?;
        assert!(!jobs.burst_state(name).await?.1);
        git(&base, &["update-ref", "refs/remotes/origin/topic", "HEAD"]).await?;
        assert!(jobs.burst_state(name).await?.1);
        git(&base, &["config", "remote.origin.url", "other"]).await?;
        assert!(jobs.burst_state(name).await.is_err());
        assert_eq!(
            fs::read_to_string(base.join("AGENTS.md"))?,
            "a synthetic bot"
        );
        Ok(())
    }

    #[tokio::test]
    async fn no_instructions_or_unseeded_source_is_not_a_checkout() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let jobs = Jobs::new(dir.path())?;
        let name = "fixture/empty";
        assert!(jobs.fetch_burst(name).await.is_err());
        jobs.worktree("seed", &json!({"repo":name})).await?;
        jobs.fetch_burst(name).await?;
        assert!(jobs.burst_state(name).await.is_err());
        Ok(())
    }
}
