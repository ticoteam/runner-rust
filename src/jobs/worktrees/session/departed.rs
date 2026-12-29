//! Departed sessions use the supervisor's existing assignment feed. No
//! client or refresh callback is available to the cleanup worker.
use super::super::{Jobs, Marker, read};
use super::{Repository, Tree, claim, inside, key, lock, session_root};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{task::JoinSet, time::Instant};

#[cfg(test)]
mod tests;
const LIMIT: usize = 10;

#[derive(Default)]
struct Owners {
    bots: BTreeSet<String>,
    repos: BTreeSet<String>,
}

impl Owners {
    fn parse(rows: &Value) -> Option<Self> {
        let mut set = Self::default();
        for row in rows.get("assignments").unwrap_or(rows).as_array()? {
            let bot = key(row["bot"].as_str()?.trim_start_matches("bot:")).ok()?;
            set.bots.insert(bot.into());
            set.repos
                .insert(format!("fixtures/{bot}").to_ascii_lowercase());
            for name in [
                &row["repository"],
                &row["config"]["repo"],
                &row["worktree"]["repo"],
            ] {
                if !name.is_null() {
                    set.repos.insert(name.as_str()?.to_ascii_lowercase());
                }
            }
        }
        Some(set)
    }
}

#[derive(Default)]
struct View {
    answer: Option<Owners>,
    held: Option<BTreeSet<PathBuf>>,
    last: Option<Instant>,
    low: bool,
}

struct Candidate {
    bot: String,
    tree: Tree,
    changed: SystemTime,
}

impl View {
    fn permits(&self, c: &Candidate) -> bool {
        let Some(owners) = &self.answer else {
            return false;
        };
        let Some(paths) = &self.held else {
            return false;
        };
        let target = Path::new(&c.tree.marker.path);
        !owners.bots.contains(&c.bot)
            && !owners.repos.contains(&c.tree.repo.name)
            && paths.iter().all(|p| {
                let path = p.strip_prefix("workspace").unwrap_or(p);
                !path.starts_with(target) && !target.starts_with(path)
            })
    }
    fn due(&self) -> bool {
        self.answer.is_some()
            && self.held.is_some()
            && self
                .last
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(3600))
    }
}

#[derive(Default, Clone)]
struct Live(Arc<Mutex<View>>);

impl Live {
    fn permits(&self, c: &Candidate) -> bool {
        self.0.lock().unwrap().permits(c)
    }
    fn held(&self, held: Option<BTreeSet<PathBuf>>) {
        self.0.lock().unwrap().held = held.filter(|paths| {
            paths.iter().all(|p| {
                !p.as_os_str().is_empty()
                    && p.components().all(|c| matches!(c, Component::Normal(_)))
            })
        });
    }
    fn collect(&self, root: &Path) -> Result<Vec<Candidate>> {
        let mut all = Vec::new();
        let dir = inside(root, "links")?;
        if !dir.try_exists()? {
            return Ok(all);
        }
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if !entry.file_type()?.is_file()
                || !entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b"session-")
                || entry.metadata()?.len() > 65536
            {
                continue;
            }
            let Ok(Some(marker)) = read::<Marker>(&path) else {
                continue;
            };
            if marker.checkout_state != "ready"
                || marker.parking.is_some()
                || !super::reserved(&marker)
                || path.file_stem().and_then(|v| v.to_str()) != Some(marker.link_id.as_str())
            {
                continue;
            }
            let Some(bot) = marker
                .session_bot
                .as_deref()
                .filter(|s| key(s).is_ok())
                .map(str::to_owned)
            else {
                continue;
            };
            let Ok(repo) = Repository::new(root, &marker.repo) else {
                continue;
            };
            if key(&marker.task_id).is_err()
                || marker.path != format!("{}/{}", session_root(&repo), marker.task_id)
            {
                continue;
            }
            let Ok(dir) = inside(&repo.workspace, &marker.path) else {
                continue;
            };
            let tree = Tree {
                repo,
                marker,
                dir,
                file: path,
                known: true,
                recovery: None,
            };
            let Ok(changed) = tree.last_use() else {
                continue;
            };
            let item = Candidate { tree, bot, changed };
            if self.permits(&item) && item.tree.check_age().is_ok() {
                all.push(item);
            }
        }
        all.sort_by_key(|c| c.changed);
        Ok(all)
    }

    async fn remove(&self, root: &Path, c: &Candidate) -> Result<u64> {
        ensure!(self.permits(c), "assignment changed");
        let repo = &c.tree.repo;
        let _repo = lock(root, &format!("repository:{}", repo.name))?;
        repo.verify()?;
        let mut lease = claim(root, repo.clone(), &c.tree.marker.task_id).await?;
        let tree = &mut lease.tree;
        ensure!(
            tree.marker.session_bot.as_deref() == Some(c.bot.as_str())
                && tree.dir == c.tree.dir
                && tree.last_use()? == c.changed,
            "session changed"
        );
        tree.check_age()?;
        let dir = tree.dir.clone();
        let bytes = tokio::task::spawn_blocking(move || logical_size(&dir)).await??;
        ensure!(bytes > 0 && self.permits(c), "unavailable session");
        tree.park_with(root, false, |from, to| {
            // A new answer, wake or live hold cannot race the final rename.
            let view = self.0.lock().unwrap();
            ensure!(view.permits(c), "session returned");
            fs::rename(from, to)?;
            Ok(())
        })
        .await?;
        Ok(bytes)
    }

    async fn sweep(
        &self,
        root: &Path,
        low: bool,
        enough: &impl Fn() -> bool,
    ) -> Result<Vec<usize>> {
        let mut counts = Vec::new();
        loop {
            let scan = self.clone();
            let path = root.to_owned();
            let items = tokio::task::spawn_blocking(move || scan.collect(&path)).await??;
            let removed = self.batch(root, items, enough).await;
            let count = removed.len();
            counts.push(count);
            self.looked(count);
            if count < LIMIT || !low || enough() {
                return Ok(counts);
            }
            tokio::task::yield_now().await;
        }
    }

    fn looked(&self, count: usize) {
        let mut view = self.0.lock().unwrap();
        if count < LIMIT && view.answer.is_some() && view.held.is_some() {
            view.last = Some(Instant::now());
        }
    }

    async fn batch(
        &self,
        root: &Path,
        items: Vec<Candidate>,
        enough: &impl Fn() -> bool,
    ) -> Vec<u64> {
        let mut removed = Vec::new();
        for candidate in items {
            if removed.len() == LIMIT || enough() {
                break;
            }
            if let Ok(bytes) = self.remove(root, &candidate).await {
                removed.push(bytes);
            }
        }
        removed
    }
}

fn logical_size(dir: &Path) -> Result<u64> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    let volume = dir.symlink_metadata()?.dev();
    let mut pending = vec![dir.to_owned()];
    let mut size = 0_u64;
    let mut entries = 0;
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            entries += 1;
            ensure!(entries <= 10000, "oversize inventory");
            let meta = entry.metadata()?;
            #[cfg(unix)]
            ensure!(meta.dev() == volume, "cross-volume entry");
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                ensure!(meta.is_file(), "non-regular session entry");
                size = size.saturating_add(meta.len());
            }
        }
    }
    Ok(size)
}

#[derive(Default)]
pub(crate) struct SessionSweep {
    live: Live,
    running: JoinSet<()>,
    last_observed: Option<SystemTime>,
}

impl SessionSweep {
    pub(crate) fn wake(&self) {
        *self.live.0.lock().unwrap() = View::default();
    }
    pub(crate) fn observe(&mut self) {
        let now = SystemTime::now();
        if let Some(t) = self.last_observed.replace(now)
            && !matches!(now.duration_since(t),Ok(d) if d<=Duration::from_secs(90))
        {
            self.wake();
        }
    }
    pub(crate) fn answer(&self, rows: &Value) {
        let owners = Owners::parse(rows);
        self.live.0.lock().unwrap().answer = owners;
    }
    pub(crate) fn protect(&self) {
        self.live.held(None);
    }
    pub(crate) fn schedule(&mut self, jobs: &Jobs, held: Option<BTreeSet<PathBuf>>, low: bool) {
        self.live.held(held);
        self.live.0.lock().unwrap().low = low;
        while self.running.try_join_next().is_some() {}
        if !self.running.is_empty() || !self.live.0.lock().unwrap().due() {
            return;
        }
        let root = jobs.root.clone();
        let live = self.live.clone();
        self.running.spawn(async move {
            // Count only fresh capacity readings. Archived Git data can
            // consume most of the logical bytes in a removed directory.
            let enough = || low && !live.0.lock().unwrap().low;
            let _ = live.sweep(&root, low, &enough).await;
        });
    }
    pub(crate) async fn finish(&mut self) {
        self.wake();
        while self.running.join_next().await.is_some() {}
    }
}
