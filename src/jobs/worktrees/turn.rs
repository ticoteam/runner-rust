//! Turn placement is limited to the same private fixtures as maintenance.
use super::{Jobs, Repository, Tree, digest, git, lock, memory, session, text};
use crate::jobs::{
    repositories::{CatchUp, Fetch},
    storage::ResourceLock,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::time::Instant;

pub(super) mod copying;
mod freshness;
mod priority;
use freshness::{History, chat, shared};
use priority::{Line, Waiting};

struct Placement {
    repo: String,
    shared: bool,
    history: Arc<Mutex<History>>,
    base: String,
    generation: Value,
    retry: bool,
    warning: Option<String>,
}

/// Placements by bot, the line for each repository's checkout, and the
/// permit to write a new task checkout.
#[derive(Default)]
pub(crate) struct Checkouts(
    Mutex<HashMap<String, Placement>>,
    Line,
    Arc<tokio::sync::Mutex<()>>,
);

pub(crate) struct Checkout {
    pub directory: PathBuf,
    pub binding: Value,
    pub warning: Option<String>,
    managed: Managed,
    // Hold maintenance off until the last provider and any fallback are done.
    _guards: Vec<Arc<ResourceLock>>,
}

enum Managed {
    Base(Repository),
    Local(Repository),
    Task(Box<Tree>),
    Session(Box<Tree>),
    Pass(Box<memory::Pass>),
}

impl Checkout {
    pub(crate) async fn publication_git(&self, args: &[&str]) -> Result<String> {
        git(&self.directory, args).await
    }

    pub(crate) async fn publish_burst(&self, screen: &crate::redaction::Redactor) -> Result<()> {
        self.check_identity()?;
        let Managed::Base(repo) = &self.managed else {
            anyhow::bail!("expected a prepared Burst checkout")
        };
        repo.verify_burst(Some(screen)).await
    }

    pub(crate) fn is_pass(&self) -> bool {
        matches!(self.managed, Managed::Pass(_))
    }

    pub(crate) async fn discard_pass(&self) -> Result<Vec<String>> {
        let Managed::Pass(pass) = &self.managed else {
            anyhow::bail!("expected a disposable memory pass")
        };
        self.check_identity()?;
        pass.changes().await
    }

    fn check_identity(&self) -> Result<()> {
        let dir = &self.directory;
        ensure!(
            dir.canonicalize()? == *dir && self.binding[1] == identity(dir)?,
            "checkout changed during the turn"
        );
        Ok(())
    }

    pub(crate) async fn finish_memory(&self, run_id: &str, stateless: bool) -> Result<()> {
        self.check_identity()?;
        if let Managed::Session(tree) = &self.managed {
            return tree.finish_session(run_id, !stateless).await;
        }
        if !stateless {
            self.commit_memory(run_id).await?;
        }
        Ok(())
    }

    pub(crate) async fn commit_memory(&self, run_id: &str) -> Result<bool> {
        self.check_identity()?;
        let dir = &self.directory;
        let admin = match &self.managed {
            Managed::Pass(_) => anyhow::bail!("cannot publish a memory pass"),
            Managed::Local(_) => return Ok(false),
            Managed::Base(repo) => {
                repo.verify_base()?;
                ensure!(
                    git(dir, &["symbolic-ref", "HEAD"]).await? == "refs/heads/main",
                    "base branch changed"
                );
                dir.join(".git")
            }
            Managed::Task(tree) | Managed::Session(tree) => {
                tree.repo.verify_base()?;
                tree.verify().await?;
                tree.registration()?
            }
        };
        let recorded = memory::commit(dir, &admin, run_id).await?;
        if recorded && let Managed::Base(repo) = &self.managed {
            repo.publish_memory().await?;
        }
        Ok(recorded)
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
    pub(crate) fn timeout_reason(error: &anyhow::Error) -> Option<String> {
        error
            .downcast_ref::<copying::TimedOut>()
            .map(ToString::to_string)
    }

    pub fn warning(&self, bot: &str) -> Option<String> {
        self.0.lock().unwrap().get(bot)?.warning.clone()
    }

    async fn refresh(
        &self,
        bot: &str,
        attempt: &Value,
        repo: &Repository,
        guard: &Arc<ResourceLock>,
    ) -> Result<Option<String>> {
        let generation = &attempt["generation"];
        let id = attempt["id"].as_str().unwrap_or_default();
        let shared = shared(&attempt["config"]);
        let (history, placed) = if repo.base.try_exists()? {
            repo.verify_base()?;
            let base = identity(&repo.base.join(".git"))?;
            let placements = self.0.lock().unwrap();
            let current = placements.get(bot).filter(|p| {
                p.base == base && &p.generation == generation && !p.retry && p.shared == shared
            });
            // Placement-only probes have no turn to refresh.
            if id.is_empty()
                && let Some(previous) = current
            {
                return Ok(previous.warning.clone());
            }
            let history = placements
                .values()
                .find(|p| p.base == base)
                .map(|p| p.history.clone())
                .unwrap_or_default();
            (history, current.is_some())
        } else {
            (Arc::default(), false)
        };
        let (plan, version) = history
            .lock()
            .unwrap()
            .plan(placed, id, !shared && chat(attempt));
        let began = Instant::now();
        let (outcome, used) = if id.is_empty() {
            (repo.catch_up().await?, None)
        } else {
            repo.pull(shared, plan).await?
        };
        let (notice, retry) = match outcome {
            CatchUp::Current => (None, false),
            CatchUp::Kept(reason) => (Some(reason), false),
            CatchUp::Retry => (Some("the local source was unavailable"), true),
        };
        let warning = notice.map(|why| format!("Kept the local checkout because {why}."));
        {
            let mut record = history.lock().unwrap();
            record.active = Arc::downgrade(guard);
            if used == Some(Fetch::Foreground) && record.version == version {
                record.record(id, began);
            } else if used.is_none() {
                record.invalidate();
            }
        }
        self.0.lock().unwrap().insert(
            bot.to_owned(),
            Placement {
                repo: repo.name.clone(),
                shared,
                history: history.clone(),
                base: identity(&repo.base.join(".git"))?,
                generation: generation.clone(),
                retry,
                warning: warning.clone(),
            },
        );
        if used == Some(Fetch::Chat) {
            freshness::schedule(repo.clone(), history, guard.clone());
        }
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
        let mut waiting = Waiting {
            person: priority::person(attempt),
            seat: None,
            permit: None,
        };
        loop {
            if *stop.borrow() != crate::turn::Control::Run {
                return Ok(None);
            }
            let placed = self.place(root, attempt, Some(&mut waiting)).await;
            match placed {
                Err(error)
                    if matches!(
                        error.downcast_ref::<std::fs::TryLockError>(),
                        Some(std::fs::TryLockError::WouldBlock)
                    ) =>
                {
                    // Another repository's task can write its copy meanwhile.
                    waiting.permit = None;
                }
                Err(error) if error.is::<copying::Busy>() => {
                    tokio::select! {
                        _=stop.wait_for(|c|*c!=crate::turn::Control::Run)=>return Ok(None),
                        permit=self.2.clone().lock_owned()=>waiting.permit=Some(permit),
                    }
                    continue;
                }
                other => return other,
            }
            tokio::select! {
                _=stop.wait_for(|c|*c!=crate::turn::Control::Run)=>return Ok(None),
                _=tokio::time::sleep(delay)=>(),
            }
            delay = (delay * 2).min(std::time::Duration::from_millis(250));
        }
    }

    /// Try once, behind any person who is already waiting.
    #[cfg(test)]
    pub async fn prepare(&self, root: &Path, attempt: &Value) -> Result<Option<Checkout>> {
        self.place(root, attempt, None).await
    }

    async fn place(
        &self,
        root: &Path,
        attempt: &Value,
        mut waiting: Option<&mut Waiting>,
    ) -> Result<Option<Checkout>> {
        let row = &attempt["worktree"];
        let configured = &attempt["config"]["repo"];
        let name = match configured {
            Value::Null => "",
            Value::String(name) => name,
            _ => anyhow::bail!("expected a fixture repository name"),
        };
        if row.is_null() && name.is_empty() {
            ensure!(
                !freshness::enabled(&attempt["config"]["memory_pass"]),
                "memory pass requires its own checkout"
            );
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
        let repository = match waiting.as_deref_mut() {
            None => self.1.enter(&jobs.root, &repo.name, None)?,
            Some(turn) => {
                let person = turn.person;
                let seat = turn
                    .seat
                    .get_or_insert_with(|| self.1.join(&repo.name, person));
                let repository = self.1.enter(&jobs.root, &repo.name, Some(seat))?;
                turn.seat = None;
                repository
            }
        };
        let config = &attempt["config"];
        // A Burst ticket refers to an already prepared base. Never sync, repair,
        // migrate or open a side checkout to make a stale ticket look valid.
        if let Some(expected) = attempt["burst_repository"].as_str() {
            ensure!(
                row.is_null()
                    && expected.eq_ignore_ascii_case(&repo.name)
                    && !freshness::enabled(&config["memory_pass"])
                    && repo.burst_state().await?.1,
                "prepared Burst checkout unavailable"
            );
            return Ok(Some(Checkout {
                binding: json!([row, identity(&repo.base)?]),
                directory: repo.base.clone(),
                managed: Managed::Base(repo),
                warning: None,
                _guards: vec![Arc::new(repository)],
            }));
        }
        let lane = crate::placement::Lane::of(attempt)?;
        let task_lane = lane.name.strip_prefix("task:");
        let pass = freshness::enabled(&config["memory_pass"]);
        if config["repair_checkout"] == true
            && row.is_null()
            && !shared(config)
            && !pass
            && (attempt["personal"].is_null() || attempt["personal"] == false)
        {
            repo.repair(&jobs.root, true).await?;
        }
        if pass {
            ensure!(
                row.is_null() && task_lane.is_some() && !shared(config),
                "memory pass requires a private task"
            );
        }
        let (managed, mut warning, guards) = if row.is_null()
            && let Some(task) = task_lane
            && !shared(config)
            && (config["session"] != "bot" || config["stateless"] == true || pass)
            && !attempt["make_page"]["task"].is_object()
            && (attempt["personal"].is_null() || attempt["personal"] == false)
        {
            let parent = &attempt["task"]["session_task_id"];
            if let Some(id) = parent.as_str().filter(|id| !id.is_empty()) {
                ensure!(id == task, "session task mismatch");
            } else {
                for id in [&attempt["task"]["id"], &attempt["task_id"]] {
                    ensure!(id.is_null() || id == task, "session task mismatch");
                }
            }
            crate::jobs::storage::key(task)?;
            let _copy = if pass || copying::needed(&repo, task).await? {
                let held = waiting.and_then(|turn| turn.permit.take());
                Some(match held {
                    Some(permit) => permit,
                    None => {
                        let free = self.2.clone().try_lock_owned();
                        free.map_err(|_| copying::Busy)?
                    }
                })
            } else {
                None
            };
            if pass {
                let copy = memory::Pass::open(repo, task).await?;
                let directory = copy.directory().to_owned();
                return Ok(Some(Checkout {
                    binding: json!([row, identity(&directory)?]),
                    directory,
                    warning: None,
                    managed: Managed::Pass(Box::new(copy)),
                    _guards: vec![],
                }));
            }
            // The task has its own worktree, but still refresh the base
            // while we have the checkout lock. Preserve dirty-base warnings.
            let repository = Arc::new(repository);
            let warning = if repo.base.try_exists()? && session::upstream(&repo).await?.is_none() {
                None
            } else {
                self.refresh(bot, attempt, &repo, &repository).await?
            };
            match session::open(&jobs.root, repo.clone(), task, attempt).await {
                Ok(session) => (
                    Managed::Session(Box::new(session.tree)),
                    warning,
                    session.guards.into_iter().map(Arc::new).collect::<Vec<_>>(),
                ),
                Err(error) if error.is::<session::NoUpstream>() => {
                    git(&repo.base, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
                    (
                        Managed::Local(repo),
                        Some(error.to_string()),
                        vec![repository],
                    )
                }
                Err(error) => return Err(error),
            }
        } else if row.is_null() {
            ensure!(!pass, "memory pass requires a private checkout");
            let repository = Arc::new(repository);
            let warning = self.refresh(bot, attempt, &repo, &repository).await?;
            git(&repo.base, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
            (Managed::Base(repo), warning, vec![repository])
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
            tree.follow_branch().await?;
            // Other registered worktrees can run concurrently.
            (
                Managed::Task(Box::new(tree)),
                None,
                vec![Arc::new(registration), Arc::new(checkout)],
            )
        };
        let directory = match &managed {
            Managed::Base(repo) | Managed::Local(repo) => repo.base.clone(),
            Managed::Task(tree) | Managed::Session(tree) => tree.dir.clone(),
            Managed::Pass(copy) => copy.directory().to_owned(),
        };
        if matches!(&managed, Managed::Base(_) | Managed::Session(_))
            && !shared(config)
            && !pass
            && (attempt["personal"].is_null() || attempt["personal"] == false)
            && (directory.join("AGENT.md").symlink_metadata().is_ok()
                || directory.join("AGENTS.md").symlink_metadata().is_ok())
            && migrate_instructions(root, &directory, &managed, config["stateless"] == true)
                .await
                .is_err()
        {
            let mut note = warning.take().unwrap_or_default();
            if !note.is_empty() {
                note.push(' ');
            }
            note.push_str("Could not finish updating the checkout instructions.");
            warning = Some(note);
        }
        Ok(Some(Checkout {
            binding: json!([row, identity(&directory)?]),
            directory,
            warning,
            managed,
            _guards: guards,
        }))
    }
}

async fn migrate_instructions(
    root: &Path,
    directory: &Path,
    managed: &Managed,
    stateless: bool,
) -> Result<()> {
    use crate::host_readiness::{MIGRATION_SUBJECT, Migration, migrate};
    let moved = migrate(root, directory, stateless).await?;
    if let Managed::Base(repo) = managed {
        let waiting = match moved {
            Migration::Committed(_) => true,
            Migration::Current => {
                git(directory, &["log", "--format=%s", "origin/main..HEAD"]).await?
                    == MIGRATION_SUBJECT
            }
            Migration::Kept(_) => false,
        };
        if waiting {
            repo.publish_memory().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn private_placement_recovers_instructions_and_excludes_maintenance() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let jobs = Jobs::new(root)?;
        let turns = Checkouts::default();
        let mut row = json!({"repo":"team/test","files":{"note":"old"}});
        jobs.worktree("seed", &row).await?;
        jobs.worktree("sync", &row).await?;
        let mut attempt = json!({"bot":"demo","config":{"repo":"team/test"}});
        let held = turns.prepare(root, &attempt).await?.unwrap();
        let refusal = jobs.worktree("repair", &row).await.unwrap_err();
        assert!(refusal.to_string().contains("resource busy"));
        assert!(!held.directory.join("AGENTS.md").exists());
        drop(held);
        row["files"] = json!({"AGENTS.md":"restored"});
        jobs.worktree("seed", &row).await?;
        attempt["config"]["repair_checkout"] = json!(true);
        let recovered = turns.prepare(root, &attempt).await?.unwrap();
        assert_eq!(
            fs::read_to_string(recovered.directory.join("AGENTS.md"))?,
            crate::services::instructions("restored", false)?
        );
        drop(recovered);

        let mut task = json!({"bot":"demo","config":{"repo":"team/test"},
            "task":{"id":"issue"},"lane":"task:issue"});
        let base = Repository::new(&jobs.root, "team/test")?.base;
        git(&base, &["switch", "-c", "local-only"]).await?;
        let local = turns.prepare(root, &task).await?.unwrap();
        assert_eq!(local.directory, base);
        assert!(local.warning.as_deref().unwrap().contains("no upstream"));
        assert!(jobs.worktree("sync", &row).await.is_err());
        drop(local);
        git(&base, &["switch", "main"]).await?;
        git(&base, &["update-ref", "-d", "refs/remotes/origin/main"]).await?;
        task["task"]["id"] = json!("second");
        task["lane"] = json!("task:second");
        let unfetched = turns.prepare(root, &task).await?.unwrap();
        assert_eq!(unfetched.directory, base);
        assert!(unfetched.warning.unwrap().contains("no upstream"));
        Ok(())
    }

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
    async fn memory_finish_rechecks_the_selected_checkout_after_the_turn() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let jobs = Jobs::new(root)?;
        let row = json!({"repo":"acme/demo","task_id":"issue","link_id":"link",
            "branch":"topic","path":"tasks/issue","files":{"memory/note":"old"}});
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        let turns = Checkouts::default();
        for attempt in [
            json!({"bot":"demo","config":{"repo":"acme/demo"}}),
            json!({"bot":"demo","task":{"id":"issue"},"worktree":row}),
        ] {
            let checkout = turns.prepare(root, &attempt).await?.unwrap();
            let path = &checkout.directory;
            fs::write(path.join("memory/note"), "first")?;
            assert!(checkout.commit_memory("r1").await?);
            assert!(!checkout.commit_memory("r1").await?);
            git(path, &["switch", "--detach"]).await?;
            fs::write(path.join("memory/note"), "second")?;
            assert!(checkout.commit_memory("r2").await.is_err());
            assert_eq!(git(path, &["show", "HEAD:memory/note"]).await?, "first");
            assert_eq!(fs::read_to_string(path.join("memory/note"))?, "second");
        }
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
