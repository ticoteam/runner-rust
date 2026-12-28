//! Refresh the private mirror and explain why a damaged one stays in place.
//! Callers hold the repository lock. Outside Git writers do not know about it,
//! so an old lock file is reported and never removed.
use super::{Repository, clone_stage, git, git_status, inside, read, revision, save, text};
use crate::jobs::{
    Jobs,
    storage::{ResourceLock, lock},
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, TryLockError},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

#[cfg(all(test, unix))]
mod tests;

const SYNC_WAIT: Duration = Duration::from_secs(1);
const OLD_LOCK: Duration = Duration::from_secs(30 * 60);
const MAX_REFS: u64 = 8_000_000;
const MAIN: &str = "refs/heads/main";

/// A person has to look at the mirror. Cached data must not hide this.
#[derive(Debug)]
pub(super) struct Attention(String);

impl std::fmt::Display for Attention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "repository copy needs attention: {}", self.0)
    }
}

impl std::error::Error for Attention {}

fn attention(reason: impl Into<String>) -> anyhow::Error {
    Attention(reason.into()).into()
}

fn seconds() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

/// Find the oldest Git lock. Links and special files could redirect Git, so
/// their presence anywhere in the mirror is refused.
fn oldest_lock(mirror: &Path) -> Result<Option<(PathBuf, SystemTime)>> {
    let mut oldest: Option<(PathBuf, SystemTime)> = None;
    let mut pending = vec![mirror.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if !kind.is_file() {
                return Err(attention("the mirror contains a symlink or special file"));
            } else if path.extension().is_some_and(|ext| ext == "lock") {
                let modified = entry.metadata()?.modified()?;
                if oldest.as_ref().is_none_or(|(_, time)| modified < *time) {
                    oldest = Some((path, modified));
                }
            }
        }
    }
    Ok(oldest)
}

/// Read refs from a mirror whose loose ref directory is gone. Git refuses
/// such a repository, but its packed refs still say what it published.
fn packed_refs(mirror: &Path) -> Result<BTreeMap<String, String>> {
    let small = |name: &str| -> Result<Option<String>> {
        let path = inside(mirror, name)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        let meta = path.symlink_metadata()?;
        anyhow::ensure!(meta.is_file() && meta.len() <= MAX_REFS, "invalid ref file");
        Ok(Some(fs::read_to_string(path)?))
    };
    anyhow::ensure!(
        !inside(mirror, "reftable")?.try_exists()?,
        "unsupported ref storage"
    );
    let mut refs = BTreeMap::new();
    for line in small("packed-refs")?.unwrap_or_default().lines() {
        if line.is_empty() || line.starts_with(['#', '^']) {
            continue;
        }
        let (sha, name) = line.split_once(' ').context("invalid packed ref")?;
        anyhow::ensure!(name.starts_with("refs/"), "invalid packed ref");
        refs.insert(name.to_owned(), revision(sha)?.to_owned());
    }
    let head = small("HEAD")?.context("missing HEAD")?;
    if !head.starts_with("ref: refs/") {
        refs.insert("HEAD".into(), revision(head.trim())?.to_owned());
    }
    Ok(refs)
}

/// Another repository may borrow objects from the mirror without appearing
/// in its metadata. Alternates resolve from the borrower's objects directory.
fn borrower(root: &Path, mirror: &Path) -> Result<Option<PathBuf>> {
    let objects = mirror.join("objects").canonicalize()?;
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let store = dir.join("objects");
        let repository = dir.join("HEAD").is_file() && store.is_dir();
        let alternates = store.join("info/alternates");
        let meta = match alternates.symlink_metadata() {
            Err(e) if !repository || e.kind() == std::io::ErrorKind::NotFound => None,
            other => Some(other?),
        };
        if repository && let Some(meta) = meta {
            anyhow::ensure!(
                meta.is_file() && meta.len() <= MAX_REFS,
                "invalid alternates"
            );
            for line in fs::read_to_string(&alternates)?.lines() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                anyhow::ensure!(!line.contains(['"', '\\']), "quoted alternates");
                if store.join(line).canonicalize()? == objects {
                    return Ok(Some(dir));
                }
            }
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            // An object store holds no checkouts and can be very large.
            if entry.file_type()?.is_dir() && !(repository && entry.file_name() == "objects") {
                pending.push(entry.path());
            }
        }
    }
    Ok(None)
}

/// What the damaged mirror held when its refs were checked with the source.
struct Evidence {
    refs: BTreeMap<String, String>,
    config: Vec<u8>,
}

fn unclear(_: anyhow::Error) -> anyhow::Error {
    attention("cannot read the mirror's refs")
}

fn no_worktrees(mirror: &Path) -> Result<()> {
    let links = inside(mirror, "worktrees")?;
    if links.try_exists()? && fs::read_dir(links)?.next().is_some() {
        return Err(attention("the mirror has registered worktrees"));
    }
    Ok(())
}

impl Repository {
    /// Wait briefly for another user of this repository. Other repositories
    /// have their own locks. The busy error keeps its `TryLockError` source.
    pub(in crate::jobs) async fn hold(&self, root: &Path) -> Result<ResourceLock> {
        let until = Instant::now() + SYNC_WAIT;
        loop {
            match lock(root, &format!("repository:{}", self.name)) {
                Err(error)
                    if matches!(
                        error.downcast_ref::<TryLockError>(),
                        Some(TryLockError::WouldBlock)
                    ) =>
                {
                    if Instant::now() >= until {
                        return Err(
                            error.context("resource busy: repository sync is running, retry soon")
                        );
                    }
                }
                other => return other,
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Name a path below the private state root, without the machine's path.
    fn state_root(&self) -> Result<&Path> {
        self.mirror
            .parent()
            .and_then(Path::parent)
            .context("missing mirror root")
    }

    fn shown(&self, path: &Path) -> Result<String> {
        Ok(format!("{:?}", path.strip_prefix(self.state_root()?)?))
    }

    /// Inspect the mirror at its usual path or just after it was moved. The
    /// message always names the usual path, where a refusal leaves it.
    fn lock_problem(&self, at: &Path) -> Result<Option<anyhow::Error>> {
        let Some((path, modified)) = oldest_lock(at)? else {
            return Ok(None);
        };
        let path = self.shown(&self.mirror.join(path.strip_prefix(at)?))?;
        let age = modified.elapsed().unwrap_or_default();
        Ok(Some(attention(if age >= OLD_LOCK {
            format!(
                "Git lock {path} is {} minutes old. Check that no Git is running, then remove it by hand",
                age.as_secs() / 60
            )
        } else {
            format!("Git lock {path} is present; retry when Git has finished")
        })))
    }

    pub(super) fn stamp_mirror(&self) -> Result<()> {
        save(&inside(&self.metadata, "fetched_at")?, &seconds()?)
    }

    /// Create or refresh the mirror. Returns the name of a preserved broken
    /// copy when the mirror had to be rebuilt.
    pub(super) async fn update_mirror(&self) -> Result<Option<String>> {
        if self.mirror.try_exists()? {
            return self.fetch_mirror().await;
        }
        self.fill(&self.mirror, &self.source, true).await?;
        Ok(None)
    }

    pub(super) async fn fetch_mirror(&self) -> Result<Option<String>> {
        // This also refuses links. A lock matters only if it stops the work.
        let held = self.lock_problem(&self.mirror)?;
        if let Err(error) = self.check_config(&self.mirror, false) {
            return Err(
                held.unwrap_or_else(|| attention(format!("{error}; the mirror was left in place")))
            );
        }
        let args = [
            "fetch",
            "--no-tags",
            text(&self.source)?,
            "refs/heads/*:refs/heads/*",
        ];
        let Err(failure) = git(&self.mirror, &args).await else {
            self.stamp_mirror()?;
            return Ok(None);
        };
        // A slow transfer says nothing about the state of the mirror.
        if failure.is::<tokio::time::error::Elapsed>() {
            return Err(failure);
        }
        if let Some(problem) = self.lock_problem(&self.mirror)? {
            return Err(problem);
        }
        if self.unreadable().await? {
            return self.rebuild_mirror().await.map(Some);
        }
        if self.published().await.is_err() {
            return Err(failure);
        }
        Err(self.in_use()?)
    }

    fn in_use(&self) -> Result<anyhow::Error> {
        let path = self.shown(&self.mirror)?;
        Ok(attention(format!(
            "the mirror could not take the source refs and may still be in use; it was left in place. Inspect it with git --git-dir={path} fsck --full"
        )))
    }

    /// The seal already proves the configuration. With that intact, a missing
    /// refs directory is the one recognized reason for Git to reject the
    /// mirror while its published tips can still be checked.
    async fn unreadable(&self) -> Result<bool> {
        if inside(&self.mirror, "refs")?.try_exists()? {
            return Ok(false);
        }
        let (status, _) = git_status(&self.mirror, &["rev-parse", "--is-bare-repository"]).await?;
        Ok(status.code() == Some(128))
    }

    /// Query from outside the mirror, which may be damaged.
    async fn published(&self) -> Result<BTreeMap<String, String>> {
        let listed = git(
            &self.metadata,
            &["ls-remote", "--refs", text(&self.source)?],
        )
        .await?;
        listed
            .lines()
            .map(|line| {
                let (sha, name) = line.split_once('\t').context("invalid source ref")?;
                Ok((name.to_owned(), revision(sha)?.to_owned()))
            })
            .collect()
    }

    fn no_borrower(&self) -> Result<()> {
        let user = borrower(self.state_root()?, &self.mirror)
            .map_err(|_| attention("cannot check which repositories use this mirror"))?;
        match user {
            Some(user) => Err(attention(format!(
                "{} uses this mirror's objects",
                self.shown(&user)?
            ))),
            None => Ok(()),
        }
    }

    /// Confirm that nobody used or repaired the damaged mirror. This never
    /// awaits, so it can run directly on both sides of the move.
    fn unchanged(&self, at: &Path, evidence: &Evidence) -> Result<()> {
        if inside(at, "refs")?.try_exists()? {
            return Err(self.in_use()?);
        }
        no_worktrees(at)?;
        if let Some(problem) = self.lock_problem(at)? {
            return Err(problem);
        }
        if packed_refs(at).map_err(unclear)? != evidence.refs
            || fs::read(at.join("config"))? != evidence.config
        {
            return Err(attention("the mirror changed during inspection"));
        }
        Ok(())
    }

    /// Set the damaged mirror aside and install its replacement. A Git writer
    /// that slipped in just before the move gets its repository back.
    fn relocate(&self, stage: tempfile::TempDir, evidence: &Evidence) -> Result<String> {
        let parent = self.mirror.parent().context("missing mirror parent")?;
        let kept = format!(
            "{}.broken-{}-{}",
            text(self.mirror.strip_prefix(parent)?)?,
            seconds()?,
            uuid::Uuid::new_v4().simple()
        );
        let backup = inside(parent, &kept)?;
        super::Move::Publish.apply(&self.mirror, &backup)?;
        let moved = self
            .unchanged(&backup, evidence)
            .and_then(|()| super::Move::Publish.apply(stage.path(), &self.mirror));
        if let Err(error) = moved {
            super::Move::Publish
                .apply(&backup, &self.mirror)
                .with_context(|| format!("could not put the mirror back, preserved as {kept}"))?;
            return Err(error);
        }
        let _ = stage.keep();
        Ok(kept)
    }

    /// Fill the base from the mirror. If the mirror broke after its own
    /// refresh, rebuild it and try once more. The base is never replaced.
    pub(super) async fn fill_base(&self) -> Result<Option<String>> {
        let fresh = !self.base.try_exists()?;
        let first = if fresh {
            match clone_stage(&self.base, &self.mirror, false).await {
                // A failure to publish the clone says nothing about the mirror.
                Ok(stage) => return self.install(stage, &self.base).map(|()| None),
                Err(error) => error,
            }
        } else {
            self.check_config(&self.base, false)?;
            match self.fill(&self.base, &self.mirror, false).await {
                Ok(()) => return Ok(None),
                Err(error) => error,
            }
        };
        if first.is::<tokio::time::error::Elapsed>() || first.is::<std::io::Error>() {
            return Err(first);
        }
        if self.source.try_exists()? {
            self.check_config(&self.source, false)?;
        }
        self.check_config(&self.mirror, false)
            .map_err(|error| attention(format!("{error}; the mirror was left in place")))?;
        if !self.unreadable().await? {
            // A fetch can also fail because of the base's own refs or locks.
            return Err(if fresh { self.uncloned()? } else { first });
        }
        let kept = self.rebuild_mirror().await?;
        self.fill(&self.base, &self.mirror, false)
            .await
            .with_context(|| {
                format!("{first}; the mirror was rebuilt, but filling the base failed again")
            })?;
        Ok(Some(kept))
    }

    fn uncloned(&self) -> Result<anyhow::Error> {
        let path = self.shown(&self.mirror)?;
        Ok(attention(format!(
            "the mirror could not be cloned; it was left in place. Inspect it with git --git-dir={path} fsck --full"
        )))
    }

    /// Move a proven disposable mirror aside and install a fresh clone. Every
    /// refusal leaves the original at its usual path.
    async fn rebuild_mirror(&self) -> Result<String> {
        no_worktrees(&self.mirror)?;
        self.no_borrower()?;
        let evidence = Evidence {
            refs: packed_refs(&self.mirror).map_err(unclear)?,
            config: fs::read(self.mirror.join("config"))?,
        };
        let published = self
            .published()
            .await
            .map_err(|_| attention("cannot read source refs to prove the mirror is published"))?;
        for (name, sha) in &evidence.refs {
            let safe = if name == "HEAD" {
                published.values().any(|tip| tip == sha)
            } else {
                published.get(name) == Some(sha)
            };
            if !safe {
                return Err(attention(format!(
                    "local ref {name:?} is unpublished or differs from the source"
                )));
            }
        }
        let parent = self.mirror.parent().context("missing mirror parent")?;
        let prefix = format!("{}.broken-", text(self.mirror.strip_prefix(parent)?)?);
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                return Err(attention(format!(
                    "previous broken mirror {} still needs review",
                    self.shown(&entry.path())?
                )));
            }
        }
        // Finish the replacement first. A failed clone changes nothing.
        let stage = clone_stage(&self.mirror, &self.source, true).await?;
        if fs::read(stage.path().join("config"))? != evidence.config {
            return Err(attention("a rebuilt mirror would not match its seal"));
        }
        // Outside Git writers may have acted during the awaits above. Ask Git
        // first, because nothing after this point may await before the move.
        if !self.unreadable().await? {
            return Err(self.in_use()?);
        }
        self.no_borrower()?;
        self.check_config(&self.mirror, false)?;
        self.unchanged(&self.mirror, &evidence)?;
        let kept = self.relocate(stage, &evidence)?;
        self.check_config(&self.mirror, false)?;
        self.stamp_mirror()?;
        Ok(kept)
    }

    /// Describe a usable cached mirror after a source failure.
    async fn cached_mirror(&self) -> Result<Option<Value>> {
        if !self.mirror.try_exists()? {
            return Ok(None);
        }
        self.check_config(&self.mirror, false)?;
        let commit = format!("{MAIN}^{{commit}}");
        let (status, _) =
            git_status(&self.mirror, &["rev-parse", "--verify", "--quiet", &commit]).await?;
        if !status.success() {
            return Ok(None);
        }
        let age = match read::<u64>(&inside(&self.metadata, "fetched_at")?) {
            Ok(Some(at)) => format!("{} minutes old", seconds()?.saturating_sub(at) / 60),
            _ => "age unknown".into(),
        };
        Ok(Some(json!({
            "full_name": self.name,
            "cached": true,
            "default_branch": "main",
            "warning": format!("Could not refresh the source; using the local mirror ({age})"),
        })))
    }
}

impl Jobs {
    /// Refresh only the private mirror of a seeded fixture. The managed base
    /// is untouched. An unavailable source can fall back to the last mirror,
    /// but a mirror that needs attention is always an error.
    pub async fn refresh_mirror(&self, name: &str) -> Result<Value> {
        let repo = Repository::new(&self.root, name)?;
        let _guard = repo.hold(&self.root).await?;
        if repo.source.try_exists()? {
            repo.verify_source()?;
        }
        match repo.update_mirror().await {
            Ok(preserved) => Ok(json!({
                "full_name": repo.name,
                "refreshed": true,
                "default_branch": "main",
                "preserved_mirror": preserved,
            })),
            Err(error) if error.is::<Attention>() => Err(error),
            Err(error) => repo.cached_mirror().await?.ok_or(error),
        }
    }
}
