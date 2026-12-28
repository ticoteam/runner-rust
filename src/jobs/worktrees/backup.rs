//! Copy committed work to a link's wip branch without holding its checkout.
//! One record per link carries the outcome across restarts. Its own lock keeps
//! a second copy out, while turns, inspection and removal remain available.
use super::{Jobs, Marker, Repository, Tree, git, git_status, inside, key, read, revision, save};
use crate::jobs::storage::{ResourceLock, directory, lock};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::Semaphore,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const INTERVAL: Duration = Duration::from_secs(300);
const AFTER_REFUSAL: Duration = Duration::from_secs(3600);
const DEADLINE: Duration = Duration::from_secs(60);
const AT_ONCE: usize = 8;

#[derive(Default, Serialize, Deserialize)]
struct Record {
    /// The last commit that landed, retained through later failures.
    head: Option<String>,
    /// Unix seconds of the last attempt. Wall time survives a restart.
    at: u64,
    error: Option<String>,
    timed_out: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Record {
    /// An unreadable record only loses a delay. It must not block a checkout.
    fn load(root: &Path, link: &str) -> Option<Self> {
        let file = inside(root, &format!("copies/{}.json", key(link).ok()?)).ok()?;
        read(&file).ok().flatten()
    }

    fn store(&self, root: &Path, link: &str) -> Result<()> {
        let folder = directory(root, "copies")?;
        save(&inside(&folder, &format!("{}.json", key(link)?))?, self)
    }

    fn waiting(&self, now: u64) -> bool {
        let wait = if self.error.is_some() && !self.timed_out {
            AFTER_REFUSAL
        } else {
            INTERVAL
        };
        // A clock set backwards must not postpone a copy indefinitely.
        now.checked_sub(self.at)
            .is_some_and(|age| age < wait.as_secs())
    }

    fn copied(&self) -> Option<&String> {
        self.head.as_ref().filter(|head| revision(head).is_ok())
    }
}

/// Outer contexts are fixed text. Never report a cause, which may hold a path.
fn reason(error: &anyhow::Error) -> String {
    format!("Unpushed commits not backed up: {error}")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(300)
        .collect()
}

fn attempt_lock(root: &Path, link: &str) -> Result<ResourceLock> {
    lock(root, &format!("copy:{link}"))
}

/// Let a copy that is about to finish do so before reporting it as busy.
async fn hold(root: &Path, link: &str) -> Result<ResourceLock> {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        match attempt_lock(root, link) {
            Err(_) if Instant::now() < until => sleep(Duration::from_millis(25)).await,
            other => return other.context("another copy of this checkout is running"),
        }
    }
}

/// Bring a finished copy into a registration whose link lock is held.
pub(super) fn absorb(root: &Path, marker: &mut Marker) -> bool {
    let Some(record) = Record::load(root, &marker.link_id) else {
        return false;
    };
    let mut changed = marker.report.backup_failed != record.error.is_some();
    marker.report.backup_failed = record.error.is_some();
    if let Some(head) = record.copied()
        && marker.backup_head.as_ref() != Some(head)
    {
        marker.backup_head = Some(head.clone());
        changed = true;
    }
    changed
}

/// Copies go to the sealed source by path. The base must still name its own
/// mirror for both directions, and no rewrite may redirect either address.
async fn check_destination(repo: &Repository) -> Result<()> {
    const REFUSED: &str = "origin is not this task's repository; nothing pushed";
    ensure!(repo.source.is_dir(), "the task's repository is unavailable");
    ensure!(
        repo.verify_source().is_ok() && repo.verify_base().is_ok(),
        REFUSED
    );
    let mirror = super::text(&repo.mirror)?;
    for args in [
        &["remote", "get-url", "--all", "origin"][..],
        &["remote", "get-url", "--push", "--all", "origin"],
    ] {
        let (status, urls) = git_status(&repo.base, args).await?;
        ensure!(status.success() && urls == mirror, REFUSED);
    }
    let (status, _) = git_status(&repo.base, &["config", "--get-regexp", r"^url\."]).await?;
    ensure!(status.code() == Some(1), REFUSED);
    Ok(())
}

impl Tree {
    fn state_root(&self) -> Result<&Path> {
        self.file
            .parent()
            .and_then(Path::parent)
            .context("missing state root")
    }

    /// Move the wip branch forward. `known` permits replacing the last copy
    /// after a local rewrite. Any other history belongs to another writer.
    async fn push_copy(&self, head: &str, known: Option<&str>) -> Result<()> {
        revision(head)?;
        check_destination(&self.repo).await?;
        let reference = self.wip_ref();
        let there = self.source_head(&reference).await?;
        let lease = match there.as_deref() {
            Some(old) if old == head => return Ok(()),
            Some(old) if Some(old) == known || self.repo.ancestor(old, head).await? => old,
            Some(_) => bail!("its wip branch holds other work, kept as it is"),
            None => "",
        };
        // The base outlives a checkout removed while this push is running.
        git(
            &self.repo.base,
            &[
                "push",
                &format!("--force-with-lease={reference}:{lease}"),
                super::text(&self.repo.source)?,
                &format!("{head}:{reference}"),
            ],
        )
        .await?;
        Ok(())
    }

    /// Requires the copy lock. A timeout drops Git and its process group.
    async fn copy(&self, head: &str, rewrite: bool, deadline: Duration) -> Result<()> {
        let record = Record::load(self.state_root()?, &self.marker.link_id);
        let known = record
            .as_ref()
            .and_then(Record::copied)
            .or(self.marker.backup_head.as_ref())
            .filter(|_| rewrite)
            .map(String::as_str);
        match timeout(deadline, self.push_copy(head, known)).await {
            Ok(result) => self.settle(result.map(|()| head), false),
            Err(_) => {
                let seconds = deadline.as_secs();
                let error = anyhow!("the repository did not answer within {seconds} s");
                self.settle(Err(error), true)
            }
        }
    }

    fn settle(&self, result: Result<&str>, timed_out: bool) -> Result<()> {
        let root = self.state_root()?;
        let link = &self.marker.link_id;
        let mut record = Record::load(root, link).unwrap_or_default();
        record.at = now();
        record.timed_out = timed_out;
        record.error = result.as_ref().err().map(reason);
        if let Ok(head) = &result {
            record.head = Some((*head).to_owned());
        }
        record.store(root, link)?;
        result.map(|_| ())
    }

    /// Cleanup already holds the checkout. It may only add to the wip branch,
    /// so a rewritten history is refused even over this runner's own copy.
    pub(super) async fn preserve(&mut self) -> Result<()> {
        ensure!(
            self.known && self.marker.checkout_state == "ready",
            "checkout not ready"
        );
        let head = self.verify().await?;
        let _copy = hold(self.state_root()?, &self.marker.link_id).await?;
        self.copy(&head, false, DEADLINE).await?;
        self.marker.backup_head = Some(head);
        self.marker.report.backup_failed = false;
        self.transition("ready")
    }

    /// The WIP ref already contains the entire checkout. Offer only the
    /// committed prefix to the task branch, without rewriting its history.
    pub(super) async fn confirm_moved_save(&self, saved: &str, publish_topic: bool) -> Result<()> {
        check_destination(&self.repo).await?;
        ensure!(
            self.marker.backup_head.as_deref() == Some(saved),
            "checkout changed during save"
        );
        if publish_topic {
            self.publish_moved_tip(saved).await?;
        }
        ensure!(
            self.source_head(&self.wip_ref()).await?.as_deref() == Some(saved),
            "saved checkout changed during publication"
        );
        Ok(())
    }

    async fn publish_moved_tip(&self, saved: &str) -> Result<()> {
        let tip = revision(self.marker.before_snapshot.as_deref().unwrap_or(saved))?;
        let main = self
            .source_head("refs/heads/main")
            .await?
            .context("missing default branch")?;
        if self.repo.ancestor(tip, &main).await? {
            return Ok(());
        }
        ensure!(
            self.repo.ancestor(tip, saved).await?,
            "saved checkout diverged from its original tip"
        );

        // A registration from before the tip was recorded may already
        // contain a draft. In doubt leave the whole save on WIP alone.
        let draft = git(
            &self.repo.base,
            &[
                "rev-list",
                "-1",
                "--grep=^Preserve staged fixture changes$",
                "--grep=^Preserve unstaged fixture changes$",
                tip,
                "--",
            ],
        )
        .await?;
        if draft.is_empty() {
            let target = format!("refs/heads/{}", self.marker.branch);
            let _status = git_status(
                &self.repo.base,
                &[
                    "push",
                    super::text(&self.repo.source)?,
                    &format!("{tip}:{target}"),
                ],
            )
            .await?;
        }
        Ok(())
    }

    /// Decide from local state alone, so a pass never waits on a repository.
    async fn copy_due(&self) -> Result<Option<String>> {
        let root = self.state_root()?;
        let link = &self.marker.link_id;
        let record = Record::load(root, link).unwrap_or_default();
        let waiting = record.waiting(now());
        if waiting && record.error.is_none() {
            return Ok(None);
        }
        let head = self.verify().await?;
        let (ahead, _) = self.distance().await?;
        if ahead == 0 {
            // The work was published another way. Retire the old warning.
            if record.error.is_some()
                && let Ok(_copy) = attempt_lock(root, link)
            {
                Record {
                    error: None,
                    timed_out: false,
                    ..record
                }
                .store(root, link)?;
            }
            return Ok(None);
        }
        let last = record.copied().or(self.marker.backup_head.as_ref());
        Ok((!waiting && last != Some(&head)).then_some(head))
    }
}

/// Copies in progress for one runner. Dropping this stops all of them.
pub struct Backups {
    jobs: Jobs,
    running: BTreeMap<String, JoinHandle<()>>,
    slots: Arc<Semaphore>,
    deadline: Duration,
}

impl Drop for Backups {
    fn drop(&mut self) {
        for copy in self.running.values() {
            copy.abort();
        }
    }
}

impl Backups {
    /// The default is 60 seconds for each attempt, excluding its queue time.
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn running(&self) -> usize {
        self.running.values().filter(|c| !c.is_finished()).count()
    }

    /// Wait for one link's current copy, if there is one.
    pub async fn finish(&mut self, link: &str) {
        if let Some(copy) = self.running.get_mut(link) {
            let _ = copy.await;
            self.running.remove(link);
        }
    }

    /// Start every due copy and return their number without awaiting them.
    /// One damaged registration or repository does not stop the others.
    pub async fn pass(&mut self) -> Result<usize> {
        self.running.retain(|_, copy| !copy.is_finished());
        let mut started = 0;
        let mut paths = Vec::new();
        for entry in fs::read_dir(directory(&self.jobs.root, "links")?)? {
            paths.push(entry?.path());
        }
        paths.sort();
        for path in paths {
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Ok(Some(marker)) = read::<Marker>(&path) else {
                continue;
            };
            if marker.checkout_state != "ready"
                || super::session::reserved(&marker)
                || self.running.contains_key(&marker.link_id)
            {
                continue;
            }
            let Ok(repo) = Repository::new(&self.jobs.root, &marker.repo) else {
                continue;
            };
            let row = json!({"task_id":marker.task_id, "link_id":marker.link_id});
            let Ok(tree) = Tree::load(&self.jobs.root, repo, &row).await else {
                continue;
            };
            let Ok(Some(head)) = tree.copy_due().await else {
                continue;
            };
            let (root, slots) = (self.jobs.root.clone(), self.slots.clone());
            let deadline = self.deadline;
            let link = marker.link_id.clone();
            let copy = tokio::spawn(async move {
                let Ok(_slot) = slots.acquire_owned().await else {
                    return;
                };
                // An explicit backup may have started since the decision.
                if let Ok(_copy) = attempt_lock(&root, &marker.link_id) {
                    let _ = tree.copy(&head, true, deadline).await;
                }
            });
            self.running.insert(link, copy);
            started += 1;
        }
        Ok(started)
    }
}

impl Jobs {
    pub fn backups(&self) -> Backups {
        Backups {
            jobs: self.clone(),
            running: BTreeMap::new(),
            slots: Arc::new(Semaphore::new(AT_ONCE)),
            deadline: DEADLINE,
        }
    }

    /// Put finished copies on heartbeat rows. This reads no Git repository
    /// and takes no checkout lock, so it also works during a turn.
    pub fn report_copies(&self, reports: &mut [Value]) {
        for report in reports {
            let Some(record) = report["link_id"]
                .as_str()
                .and_then(|link| Record::load(&self.root, link))
            else {
                continue;
            };
            if let Some(head) = record.copied() {
                report["backed_up"] = json!(head);
            }
            if let Some(error) = record.error {
                report["backup_error"] = json!(error);
            } else if let Some(row) = report.as_object_mut() {
                row.remove("backup_error");
            }
        }
    }

    /// An explicit request ignores the retry delay. It still takes only the
    /// copy lock while the repository is being contacted.
    pub(super) async fn copy_worktree(&self, input: &Value) -> Result<()> {
        let name = input["repo"]
            .as_str()
            .context("local repository name required")?;
        let repo = Repository::new(&self.root, name)?;
        let mut tree = Tree::load(&self.root, repo, input).await?;
        ensure!(
            tree.known
                && tree.marker.checkout_state == "ready"
                && !super::session::reserved(&tree.marker),
            "checkout not ready"
        );
        let link = tree.marker.link_id.clone();
        let _copy = hold(&self.root, &link).await?;
        let result = match tree.verify().await {
            Ok(head) => tree.copy(&head, true, DEADLINE).await,
            Err(error) => tree.settle(Err(error), false),
        };
        // Success continues to an inspection, which updates the registration.
        // After a failure, update it now unless an action or turn owns it.
        if result.is_err()
            && let Ok(_link) = lock(&self.root, &format!("link:{link}"))
            && let Some(marker) = read::<Marker>(&tree.file)?
        {
            tree.marker = marker;
            if absorb(&self.root, &mut tree.marker) {
                save(&tree.file, &tree.marker)?;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_wait_an_hour_and_other_attempts_five_minutes() {
        let mut record = Record {
            at: 10_000,
            ..Record::default()
        };
        for (error, timed_out, wait) in [
            (None, false, 300),
            (Some("slow"), true, 300),
            (Some("refused"), false, 3600),
        ] {
            record.error = error.map(str::to_owned);
            record.timed_out = timed_out;
            assert!(record.waiting(record.at));
            assert!(record.waiting(record.at + wait - 1));
            assert!(!record.waiting(record.at + wait));
            assert!(!record.waiting(record.at - 1));
        }
        assert!(!Record::default().waiting(now()));
    }

    #[test]
    fn reasons_omit_causes_and_stay_short() {
        let error = anyhow!("/private/location").context("Git push failed");
        assert_eq!(
            reason(&error),
            "Unpushed commits not backed up: Git push failed"
        );
        assert_eq!(reason(&anyhow!("x\n".repeat(400))).chars().count(), 300);
    }
}
