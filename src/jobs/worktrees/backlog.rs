//! Publish only existing, sealed main branches to their disposable fixture
//! source. No checkout contents are staged and no divergence is resolved.
use super::{Jobs, Repository, git, lock, other_operation, text};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::collections::BTreeSet;

impl Jobs {
    /// Take the first successful assignment snapshot. A failed attempt by one
    /// bot must not consume the shared path for a different allowed bot.
    pub async fn publish_backlog(
        &self,
        snapshot: &Value,
        shutdown: &tokio::sync::watch::Receiver<bool>,
    ) -> Vec<String> {
        let mut published = BTreeSet::new();
        let rows = snapshot.get("assignments").unwrap_or(snapshot).as_array();
        for row in rows.into_iter().flatten() {
            if *shutdown.borrow() {
                break;
            }
            if row["assigned_here"] == false
                || row["burst_guest"] == true
                || row["repository_present"] == false
                || row["access_refused"] == true
                || row["push_ok"] == false
                || row["bot"]
                    .as_str()
                    .is_none_or(|s| crate::hub::segment(s).is_err())
            {
                continue;
            }
            let Some(name) = row["config"]["repo"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Ok(repo) = Repository::new(&self.root, name) else {
                continue;
            };
            if published.contains(&repo.name) || !repo.base.is_dir() {
                continue;
            }
            let Ok(_guard) = lock(&self.root, &format!("repository:{}", repo.name)) else {
                continue;
            };
            if publish(&repo).await.is_ok() {
                published.insert(repo.name);
            }
        }
        published.into_iter().collect()
    }
}

async fn publish(repo: &Repository) -> Result<()> {
    repo.verify()?;
    for folder in [&repo.base, &repo.source] {
        ensure!(
            git(folder, &["symbolic-ref", "HEAD"]).await? == "refs/heads/main"
                && !other_operation(&folder.join(".git"))?
                && !folder.join(".git/MERGE_HEAD").try_exists()?,
            "cannot publish this checkout"
        );
    }
    let head = git(&repo.base, &["rev-parse", "HEAD"]).await?;
    let upstream = git(&repo.source, &["rev-parse", "HEAD"]).await?;
    if upstream == head {
        return Ok(());
    }
    ensure!(
        repo.ancestor(&upstream, &head).await?,
        "source is ahead or diverged"
    );
    ensure!(
        git(&repo.source, &["status", "--porcelain", "--ignored", "-z"])
            .await?
            .is_empty(),
        "source has edits"
    );
    git(
        &repo.source,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            text(&repo.base)?,
            &head,
        ],
    )
    .await?;
    git(
        &repo.source,
        &["merge", "--ff-only", "--no-overwrite-ignore", &head],
    )
    .await?;
    ensure!(
        git(&repo.source, &["rev-parse", "HEAD"]).await? == head,
        "source changed during publish"
    );
    Ok(())
}
