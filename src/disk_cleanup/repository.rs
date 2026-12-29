//! Repository state that a supplied publication verdict cannot speak for: a
//! fetch in progress, Git work left halfway and edits made after the verdict.
//! Only files inside the fixture are read. No Git command runs here.
use super::{Snapshot, safety};
use std::{
    collections::BTreeSet,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

const ENTRY_LIMIT: usize = 32_768;

/// Base clones with a fetch or a prune running, named by fixture path.
/// Clones of this value share one register.
#[derive(Clone, Default)]
pub struct Fetches(Arc<Mutex<BTreeSet<PathBuf>>>);

/// Exclusive use of one base clone, given back when dropped.
pub struct Fetch {
    base: PathBuf,
    register: Fetches,
}

impl Fetches {
    /// None while someone else has the clone. Never waits for them.
    pub fn try_hold(&self, base: impl Into<PathBuf>) -> Option<Fetch> {
        let base = base.into();
        let free = self.entries().insert(base.clone());
        free.then(|| Fetch {
            base,
            register: self.clone(),
        })
    }

    fn entries(&self) -> MutexGuard<'_, BTreeSet<PathBuf>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.register.entries().remove(&self.base);
    }
}

/// Whether Git left a lock file anywhere outside the object store. A folder
/// that cannot be read in full counts as locked.
pub(super) fn git_locked(git: &Path) -> bool {
    let objects = git.join("objects");
    let mut pending = vec![git.to_owned()];
    let mut remaining = ENTRY_LIMIT;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = dir.read_dir() else {
            return true;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return true;
            };
            let Ok(kind) = entry.file_type() else {
                return true;
            };
            if remaining == 0 {
                return true;
            }
            remaining -= 1;
            let path = entry.path();
            if kind.is_dir() {
                if path != objects {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "lock") {
                return true;
            }
        }
    }
    false
}

/// Follow a path recorded by Git to a real folder inside the fixture, one
/// component at a time. None for links, mounts, escapes and missing folders.
fn recorded_folder(root: &Path, from: &Path, record: &str, snap: &Snapshot) -> Option<PathBuf> {
    let record = Path::new(record.trim());
    if record.as_os_str().is_empty() {
        return None;
    }
    let joined = root.join(from).join(record);
    let real = root.canonicalize().ok()?;
    let inside = joined
        .strip_prefix(root)
        .or_else(|_| joined.strip_prefix(&real))
        .ok()?;
    let mut at = PathBuf::new();
    for part in inside.components() {
        match part {
            Component::Normal(name) => at.push(name),
            Component::CurDir => continue,
            Component::ParentDir if at.pop() => continue,
            _ => return None,
        }
        if snap.mounts.iter().any(|mount| at.starts_with(mount))
            || !root.join(&at).symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            return None;
        }
    }
    (!at.as_os_str().is_empty()).then_some(at)
}

fn unfinished(git: &Path) -> bool {
    safety::UNFINISHED.iter().any(|marker| {
        !git.join(marker)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    })
}

/// Whether a checkout whose `.git` is a file has nothing underway, in its own
/// Git folder or the one it shares with its clone. A pointer that leads
/// nowhere readable is not idle. Fixtures may also use placeholder text
/// without a pointer, and for those the supplied verdict stands.
pub(super) fn linked_idle(root: &Path, checkout: &Path, snap: &Snapshot) -> bool {
    let Some(record) = safety::text(&root.join(checkout).join(".git")) else {
        return false;
    };
    let Some(pointer) = record.strip_prefix("gitdir:") else {
        return true;
    };
    let Some(own) = recorded_folder(root, checkout, pointer, snap) else {
        return false;
    };
    if unfinished(&root.join(&own)) {
        return false;
    }
    let common = root.join(&own).join("commondir");
    match common.symlink_metadata() {
        Err(e) => e.kind() == ErrorKind::NotFound,
        Ok(_) => safety::text(&common)
            .and_then(|record| recorded_folder(root, &own, &record, snap))
            .is_some_and(|shared| !unfinished(&root.join(shared))),
    }
}

/// Whether everything in a checkout besides untracked build output is still
/// what the verdict was given for. A new, changed or missing file is work the
/// verdict never saw, whether or not Git ignores it.
pub(super) fn unedited(root: &Path, checkout: &Path, cache: &Path, snap: &Snapshot) -> bool {
    let tracked = |rel: &Path| snap.tracked.iter().any(|file| file.starts_with(rel));
    if snap
        .tracked
        .iter()
        .filter(|file| file.starts_with(checkout) && !file.starts_with(cache))
        .any(|file| root.join(file).symlink_metadata().is_err())
    {
        return false;
    }
    let mut pending = vec![checkout.to_owned()];
    let mut remaining = ENTRY_LIMIT;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = root.join(&dir).read_dir() else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            let rel = dir.join(entry.file_name());
            if rel == cache || entry.file_name() == ".git" {
                continue;
            }
            let output = rel
                .strip_prefix(checkout)
                .ok()
                .and_then(Path::to_str)
                .is_some_and(crate::jobs::generated_path);
            if output && !tracked(&rel) {
                continue;
            }
            let Ok(meta) = entry.path().symlink_metadata() else {
                return false;
            };
            if meta.is_dir() {
                pending.push(rel);
            } else if !meta.is_file()
                || !safety::matches_publication(root, &entry.path(), meta.len(), snap)
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_base_clone_has_one_user_at_a_time_and_others_are_unaffected() {
        let fetches = Fetches::default();
        let fetch = fetches.try_hold("workspace/repos/app").unwrap();
        assert!(fetches.clone().try_hold("workspace/repos/app").is_none());
        assert!(fetches.try_hold("workspace/repos/lib").is_some());
        drop(fetch);
        assert!(fetches.try_hold("workspace/repos/app").is_some());
    }

    #[test]
    fn git_lock_files_count_outside_the_object_store() {
        let area = tempfile::tempdir().unwrap();
        let git = area.path().join(".git");
        assert!(git_locked(&git), "a missing folder is not known to be idle");
        for dir in ["objects/pack", "refs/remotes/origin"] {
            fs::create_dir_all(git.join(dir)).unwrap();
        }
        fs::write(git.join("objects/pack/multi-pack-index.lock"), "").unwrap();
        assert!(!git_locked(&git));
        for name in ["shallow.lock", "refs/remotes/origin/main.lock"] {
            fs::write(git.join(name), "").unwrap();
            assert!(git_locked(&git), "{name}");
            fs::remove_file(git.join(name)).unwrap();
        }
        assert!(!git_locked(&git));
    }
}
