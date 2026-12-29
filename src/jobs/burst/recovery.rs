//! A Burst checkout may be used again only when the sealed source holds its
//! work. Any failed check counts as unpublished, so its commits await review.
use crate::{
    jobs::{
        Jobs,
        process::{git, git_status},
        repositories::{Repository, other_operation, revision, text},
    },
    redaction::Redactor,
    shared,
    state::{self, Store},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

const MAIN: &str = "refs/heads/main";
const TRACKING: &str = "refs/remotes/origin/main";

impl Repository {
    /// Confirm that the source's main branch holds a clean checkout's HEAD.
    /// Only a live turn can supply the marker set for publishing new commits.
    /// Check the immutable object IDs that will actually be sent, including
    /// intermediate commits and files removed again before the final tree.
    pub(in crate::jobs) async fn verify_burst(&self, screen: Option<&Redactor>) -> Result<()> {
        // Refuse a dirty or foreign checkout before contacting the source.
        let (head, _) = self.burst_state().await?;
        revision(&head)?;
        ensure!(
            git(&self.base, &["status", "--porcelain", "-z"])
                .await?
                .is_empty(),
            "checkout has uncommitted changes"
        );
        // The base refreshes the default branch. Work on another branch or
        // with another upstream would never reach it.
        for args in [
            ["symbolic-ref", "refs/remotes/origin/HEAD"].as_slice(),
            &["rev-parse", "--symbolic-full-name", "@{upstream}"],
        ] {
            let (status, name) = git_status(&self.base, args).await?;
            ensure!(
                status.success() && name == TRACKING,
                "checkout does not follow the default branch"
            );
        }

        self.fetch_burst_base().await?;
        if let Some(screen) = screen
            && !self.ancestor(&head, TRACKING).await?
        {
            self.screen_burst(&head, screen).await?;
            self.send_burst(&head).await?;
            self.fetch_burst_base().await?;
        }
        ensure!(self.ancestor(&head, TRACKING).await?, "commit unpublished");
        ensure!(
            self.burst_state().await? == (head, true),
            "checkout changed during its check"
        );
        Ok(())
    }

    async fn screen_burst(&self, head: &str, screen: &Redactor) -> Result<()> {
        let objects = git(
            &self.base,
            &[
                "--no-replace-objects",
                "rev-list",
                "--objects",
                "--no-object-names",
                head,
                "--not",
                TRACKING,
            ],
        )
        .await?;
        for oid in objects.lines() {
            revision(oid)?;
            let content = git(&self.base, &["--no-replace-objects", "cat-file", "-p", oid]).await?;
            ensure!(
                screen.text(&content) == content && !content.contains('\0'),
                "commit needs manual review"
            );
        }
        Ok(())
    }

    /// Ask the source itself. Cached tracking refs cannot prove publication.
    async fn fetch_burst_base(&self) -> Result<()> {
        self.verify_source()?;
        let mapping = format!("+{MAIN}:{TRACKING}");
        let args = [
            "fetch",
            "--no-tags",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--refmap=",
            text(&self.source)?,
            &mapping,
        ];
        timeout(Duration::from_secs(30), git(&self.base, &args)).await??;
        Ok(())
    }

    /// The fixture source is a working copy, so it pulls the commit and only
    /// fast-forwards. Diverged history stays in the checkout.
    async fn send_burst(&self, head: &str) -> Result<()> {
        ensure!(
            !other_operation(&self.base.join(".git"))?,
            "a Git operation is in progress"
        );
        let source = &self.source;
        ensure!(
            git(source, &["symbolic-ref", "HEAD"]).await? == MAIN
                && git(source, &["status", "--porcelain", "--ignored", "-z"])
                    .await?
                    .is_empty(),
            "source cannot take a commit"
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
        Ok(())
    }
}

/// Started turns that this runner owns and that have no settled result.
fn interrupted(store: &Store) -> Result<Vec<(String, String)>> {
    let db = shared::open(&store.0)?;
    let mut query = db.prepare(
        "SELECT a.id, a.payload FROM attempts a JOIN journal_owners o ON o.id=a.id
         WHERE a.phase='running' AND a.completion IS NULL ORDER BY o.rowid",
    )?;
    let rows = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, payload)| {
            let attempt: Value = serde_json::from_str(&payload).ok()?;
            let repository = attempt["burst_repository"].as_str()?.to_owned();
            Some((id, repository))
        })
        .collect())
}

impl Jobs {
    /// Whether a Burst turn may start on this checkout.
    pub async fn burst_ready(&self, name: &str) -> bool {
        matches!(self.burst_state(name).await, Ok((_, true)))
    }

    /// Whether the source holds everything in this checkout. Only a live
    /// turn may ask to push, because only it has screened its commits.
    pub async fn burst_published(&self, name: &str, push: bool) -> bool {
        let check = async {
            let repo = Repository::new(&self.root, name)?;
            let _guard = repo.hold(&self.root).await?;
            let screen = Redactor::default();
            repo.verify_burst(push.then_some(&screen)).await
        };
        check.await.is_ok()
    }

    /// Check the checkout of each interrupted Burst turn before its result is
    /// sent. Call after pending markers are restored and before they are
    /// uploaded. The finding is saved in the marker, so a second restart
    /// reports the same thing. A turn that saved its own result keeps it.
    pub async fn recover_burst(&self, store: &Store) -> Result<()> {
        for (id, repository) in interrupted(store)? {
            let path = store.pending(&id)?;
            if !path.try_exists()? {
                continue;
            }
            let mut body: Value = state::read(&path)?;
            let provisional = body["outcome"] == "interrupted"
                && body["error"].is_string()
                && body["last_seq"].is_null();
            if !provisional || !body["burst_checkout"].is_null() {
                continue;
            }
            // A restart lost the turn's redactor, so it never pushes.
            if !self.burst_published(&repository, false).await {
                body["burst_checkout"] = json!("unpublished");
                state::write(&path, &body)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn a_marker_in_an_intermediate_commit_stays_local() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let jobs = Jobs::new(tmp.path())?;
        let name = "fixture/borrowed";
        let input = json!({"repo":name,"files":{"AGENTS.md":"old"}});
        jobs.worktree("seed", &input).await?;
        jobs.worktree("sync", &input).await?;
        let repo = Repository::new(&jobs.root, name)?;
        let original = git(&repo.source, &["rev-parse", "HEAD"]).await?;
        let marker = "fictional-lease-marker";
        for content in [marker, "clean final text"] {
            std::fs::write(repo.base.join("AGENTS.md"), content)?;
            git(&repo.base, &["commit", "-am", "change"]).await?;
        }
        let err = repo
            .verify_burst(Some(&Redactor::new([marker])))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "commit needs manual review");
        assert_eq!(git(&repo.source, &["rev-parse", "HEAD"]).await?, original);
        Ok(())
    }

    #[tokio::test]
    async fn a_rebase_onto_the_base_is_not_a_committed_secret_and_the_bots_own_commit_still_is()
    -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let jobs = Jobs::new(tmp.path())?;
        let name = "fixture/rebase";
        let input = json!({"repo":name,"files":{"AGENTS.md":"init\n"}});
        jobs.worktree("seed", &input).await?;
        jobs.worktree("sync", &input).await?;
        let repo = Repository::new(&jobs.root, name)?;
        let secret = "granted-secret-value";

        // Bot writes a clean commit on its local checkout.
        std::fs::write(repo.base.join("task.txt"), "the task's work\n")?;
        git(&repo.base, &["add", "task.txt"]).await?;
        git(&repo.base, &["commit", "-m", "task work"]).await?;

        // Meanwhile someone else lands a commit on the base branch holding a
        // value this turn treats as a secret.
        std::fs::write(repo.source.join("main.txt"), format!("path={secret}\n"))?;
        git(&repo.source, &["add", "main.txt"]).await?;
        git(&repo.source, &["commit", "-m", "upstream main"]).await?;

        // Fetch upstream and rebase the bot's clean commit onto origin/main.
        repo.fetch_burst_base().await?;
        git(&repo.base, &["rebase", TRACKING]).await?;
        let screen = Redactor::new([secret]);
        repo.verify_burst(Some(&screen)).await?;
        let published = git(&repo.source, &["rev-parse", "HEAD"]).await?;
        assert_eq!(published, git(&repo.base, &["rev-parse", "HEAD"]).await?);

        // Now the bot's own commit introduces that secret: screening must block it.
        std::fs::write(repo.base.join("bot.txt"), format!("leaked={secret}\n"))?;
        git(&repo.base, &["add", "bot.txt"]).await?;
        git(&repo.base, &["commit", "-m", "bot leak"]).await?;
        let err = repo.verify_burst(Some(&screen)).await.unwrap_err();
        assert_eq!(err.to_string(), "commit needs manual review");
        assert_eq!(git(&repo.source, &["rev-parse", "HEAD"]).await?, published);
        Ok(())
    }
}
