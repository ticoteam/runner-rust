//! Turn placement is limited to the same private fixtures as maintenance.
use super::{Jobs, Repository, Tree, digest, git, lock, text};
use crate::jobs::{repositories::CatchUp, storage::ResourceLock};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

struct Placement {
    base: String,
    generation: Value,
    retry: bool,
    warning: Option<String>,
}

#[derive(Default)]
pub(crate) struct Checkouts(Mutex<HashMap<String, Placement>>);

pub(crate) struct Checkout {
    pub directory: PathBuf,
    pub binding: Value,
    pub warning: Option<String>,
    // Hold maintenance off until the last provider and any fallback are done.
    _guards: Vec<ResourceLock>,
}

impl Checkout {
    pub(crate) async fn publication_git(&self, args: &[&str]) -> Result<String> {
        git(&self.directory, args).await
    }
}

fn identity(dir: &Path) -> Result<String> {
    let metadata = dir.symlink_metadata()?;
    ensure!(metadata.is_dir(), "missing checkout directory");
    let path = text(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(digest(&format!(
            "{path}:{}:{}",
            metadata.dev(),
            metadata.ino()
        )))
    }
    #[cfg(not(unix))]
    Ok(digest(path))
}

impl Checkouts {
    pub fn warning(&self, bot: &str) -> Option<String> {
        self.0.lock().unwrap().get(bot)?.warning.clone()
    }

    async fn refresh(
        &self,
        bot: &str,
        generation: &Value,
        repo: &Repository,
    ) -> Result<Option<String>> {
        if repo.base.try_exists()? {
            repo.verify_base()?;
            let base = identity(&repo.base)?;
            if let Some(previous) = self.0.lock().unwrap().get(bot)
                && previous.base == base
                && &previous.generation == generation
                && !previous.retry
            {
                return Ok(previous.warning.clone());
            }
        }
        let (notice, retry) = match repo.catch_up().await? {
            CatchUp::Current => (None, false),
            CatchUp::Kept(reason) => (Some(reason), false),
            CatchUp::Retry => (Some("the local source was unavailable"), true),
        };
        let warning = notice.map(|why| format!("Kept the local checkout because {why}."));
        self.0.lock().unwrap().insert(
            bot.to_owned(),
            Placement {
                base: identity(&repo.base)?,
                generation: generation.clone(),
                retry,
                warning: warning.clone(),
            },
        );
        Ok(warning)
    }

    // Maintenance keeps its fail-fast contract. A claimed turn can wait
    // for another user of the same fixture without retaining partial locks.
    pub async fn wait(
        &self,
        root: &Path,
        attempt: &Value,
        mut stop: tokio::sync::watch::Receiver<crate::turn::Control>,
    ) -> Result<Option<Checkout>> {
        let mut delay = std::time::Duration::from_millis(25);
        loop {
            if *stop.borrow() != crate::turn::Control::Run {
                return Ok(None);
            }
            match self.prepare(root, attempt).await {
                Err(error)
                    if matches!(
                        error.downcast_ref::<std::fs::TryLockError>(),
                        Some(std::fs::TryLockError::WouldBlock)
                    ) => {}
                other => return other,
            }
            tokio::select! {
                _=stop.wait_for(|c|*c!=crate::turn::Control::Run)=>return Ok(None),
                _=tokio::time::sleep(delay)=>(),
            }
            delay = (delay * 2).min(std::time::Duration::from_millis(250));
        }
    }

    pub async fn prepare(&self, root: &Path, attempt: &Value) -> Result<Option<Checkout>> {
        let row = &attempt["worktree"];
        let configured = &attempt["config"]["repo"];
        let name = match configured {
            Value::Null => "",
            Value::String(name) => name,
            _ => anyhow::bail!("expected a fixture repository name"),
        };
        if row.is_null() && name.is_empty() {
            return Ok(None);
        }
        let jobs = Jobs::new(root)?;
        let bot = attempt["bot"].as_str().context("missing checkout owner")?;
        let name = if row.is_null() {
            name
        } else {
            let repo = row["repo"]
                .as_str()
                .context("missing worktree repository")?;
            ensure!(
                name.is_empty() || name.eq_ignore_ascii_case(repo),
                "worktree repository mismatch"
            );
            repo
        };
        let repo = Repository::new(&jobs.root, name)?;
        let repository = lock(&jobs.root, &format!("repository:{}", repo.name))?;
        let (directory, warning, guards) = if row.is_null() {
            let warning = self.refresh(bot, &attempt["generation"], &repo).await?;
            git(&repo.base, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
            (repo.base, warning, vec![repository])
        } else {
            repo.verify()?;
            let task = row["task_id"].as_str().context("missing worktree task")?;
            for id in [&attempt["task"]["id"], &attempt["task_id"]] {
                ensure!(id.is_null() || id == task, "worktree task mismatch");
            }
            let link = row["link_id"]
                .as_str()
                .or_else(|| row["id"].as_str())
                .context("missing worktree registration")?;
            for field in ["branch", "path"] {
                ensure!(
                    row[field].as_str().is_some_and(|s| !s.is_empty()),
                    "missing worktree {field}"
                );
            }
            let registration = lock(&jobs.root, &format!("link:{link}"))?;
            let tree = Tree::load(&jobs.root, repo, row).await?;
            let checkout = lock(&jobs.root, &format!("worktree:{}", tree.marker.path))?;
            ensure!(
                tree.known && tree.marker.checkout_state == "ready",
                "worktree is not ready"
            );
            tree.verify()
                .await
                .context("worktree registration or branch changed")?;
            // Other registered worktrees can run concurrently.
            (tree.dir, None, vec![registration, checkout])
        };
        Ok(Some(Checkout {
            binding: json!([row, identity(&directory)?]),
            directory,
            warning,
            _guards: guards,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn generation_refresh_keeps_changes_and_retries_only_unreachable_sources() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let jobs = Jobs::new(root)?;
        let turns = Checkouts::default();
        let mut attempt = json!({"bot":"demo","generation":1,"config":{"repo":"acme/demo"}});
        let seed = |value: &str| json!({"repo":"acme/demo","files":{"a":value}});
        jobs.worktree("seed", &seed("first")).await?;
        let checkout = turns.prepare(root, &attempt).await?.unwrap();
        let base = checkout.directory.clone();
        assert!(jobs.worktree("sync", &seed("first")).await.is_err());
        drop(checkout);
        let content = || fs::read_to_string(base.join("a"));
        fs::write(base.join("other"), "untracked")?;
        jobs.worktree("seed", &seed("second")).await?;
        turns.prepare(root, &attempt).await?;
        assert_eq!(content()?, "first");
        attempt["generation"] = json!(2);
        turns.prepare(root, &attempt).await?;
        assert_eq!(content()?, "second");
        assert_eq!(fs::read_to_string(base.join("other"))?, "untracked");
        jobs.worktree("seed", &seed("third")).await?;
        fs::write(base.join("a"), "dirty")?;
        attempt["generation"] = json!(3);
        turns.prepare(root, &attempt).await?;
        assert!(turns.warning("demo").unwrap().contains("uncommitted"));
        assert_eq!(content()?, "dirty");
        fs::write(base.join("a"), "second")?;
        turns.prepare(root, &attempt).await?;
        assert!(turns.warning("demo").is_some());
        assert_eq!(content()?, "second");
        let source = root.join("jobs/sources/acme__demo");
        let offline = root.join("offline");
        fs::rename(&source, &offline)?;
        attempt["generation"] = json!(4);
        turns.prepare(root, &attempt).await?;
        assert!(turns.warning("demo").unwrap().contains("unavailable"));
        fs::rename(offline, source)?;
        turns.prepare(root, &attempt).await?;
        assert_eq!(content()?, "third");
        assert!(turns.warning("demo").is_none());
        git(&base, &["commit", "--allow-empty", "-m", "local fixture"]).await?;
        jobs.worktree("seed", &seed("fourth")).await?;
        attempt["generation"] = json!(5);
        turns.prepare(root, &attempt).await?;
        assert!(turns.warning("demo").unwrap().contains("diverged"));
        assert_eq!(content()?, "third");
        Ok(())
    }

    #[tokio::test]
    async fn worktree_holds_registration_and_checks_branch_on_every_turn() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let jobs = Jobs::new(root)?;
        let turns = Checkouts::default();
        let row = json!({"repo":"acme/demo","task_id":"issue","link_id":"link",
            "branch":"topic","path":"tasks/issue"});
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        let mut attempt = json!({"bot":"demo","task":{"id":"issue"},"worktree":row});
        let checkout = turns.prepare(root, &attempt).await?.unwrap();
        let path = checkout.directory.clone();
        assert!(jobs.worktree("remove", &row).await.is_err());
        drop(checkout);
        attempt["task"]["id"] = json!("other");
        assert!(turns.prepare(root, &attempt).await.is_err());
        attempt["task"]["id"] = json!("issue");
        git(&path, &["switch", "-c", "other"]).await?;
        assert!(turns.prepare(root, &attempt).await.is_err());
        Ok(())
    }
}
