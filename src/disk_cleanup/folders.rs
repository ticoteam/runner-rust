//! A task folder may contain caches shared by multiple worktrees. Account for
//! all listed links, including those outside the cache's own checkout.
use super::{
    Snapshot,
    inventory::{closed, detail, flag},
    safety::{directory, overlaps, relative},
};
use crate::state::FileLock;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::ErrorKind,
    path::Path,
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum State {
    Closed,
    Open,
    Kept,
    Running,
}

fn classify(snap: &Snapshot, row: &Value, owner: &str, task: &str) -> State {
    let Some(bot) = owner.strip_prefix("bot:").filter(|s| !s.is_empty()) else {
        return State::Kept;
    };
    if snap.busy(bot, task) {
        return State::Running;
    }
    let info = detail(row);
    if !closed(row, &info) {
        State::Open
    } else if flag(&info["cleanup_gave_up"]) || flag(&info["error"]) {
        State::Kept
    } else {
        State::Closed
    }
}

struct Folder<'a> {
    state: State,
    // Preserve the exact path spelling for the CLI lock key.
    links: BTreeSet<(&'a str, &'a str, &'a str)>,
}

fn folder<'a>(snap: &'a Snapshot, dir: &Path) -> Option<Folder<'a>> {
    let prefix = dir.strip_prefix("workspace").ok()?;
    let mut state = State::Closed;
    let mut links = BTreeSet::new();
    for row in &snap.worktrees {
        let Some(path) = row["path"].as_str() else {
            continue;
        };
        if !Path::new(path).starts_with(prefix) {
            continue;
        }
        if !relative(Path::new(path)) {
            return None;
        }
        let owner = row["owner"].as_str().unwrap_or_default();
        let task = row["task_id"].as_str().unwrap_or_default();
        links.insert((path, owner, task));
        state = state.max(classify(snap, row, owner, task));
    }
    (!links.is_empty()).then_some(Folder { state, links })
}

pub(super) fn eligible(snap: &Snapshot, dir: &Path) -> bool {
    folder(snap, dir).is_some_and(|f| f.state == State::Closed)
}

fn try_lock(path: &Path) -> Option<FileLock> {
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => return None,
        Err(e) if e.kind() != ErrorKind::NotFound => return None,
        _ => {}
    }
    let mut options = File::options();
    options.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return None;
        }
    }
    FileLock::acquire(file).ok()
}

/// Keep all CLI locks through the final scan and removal. A failed acquisition
/// drops the already opened files, so unrelated work never waits for this pass.
pub(super) fn hold(
    root: &Path,
    dir: &Path,
    planned: &Snapshot,
    live: &Snapshot,
) -> Result<Vec<FileLock>, &'static str> {
    let before = folder(planned, dir).ok_or("changed")?;
    let now = folder(live, dir).ok_or("changed")?;
    if before.links != now.links {
        return Err("changed");
    }
    if before.state != State::Closed || now.state != State::Closed {
        return Err("in_use");
    }
    let locks = Path::new("workspace/tasks/.locks");
    if !directory(root, Path::new("workspace/tasks"))
        || overlaps(locks, &live.keep)
        || overlaps(locks, &live.mounts)
    {
        return Err("in_use");
    }
    let mut keys = BTreeSet::new();
    for (path, _, _) in now.links {
        let link = Path::new("workspace").join(path);
        if overlaps(&link, &planned.locked) || overlaps(&link, &live.locked) {
            return Err("in_use");
        }
        keys.insert(Sha256::digest(path.as_bytes())[0]);
    }
    if fs::create_dir(root.join(locks)).is_err() && !directory(root, locks) {
        return Err("in_use");
    }
    keys.into_iter()
        .map(|key| {
            let path = locks.join(format!("{key:02x}"));
            if overlaps(&path, &planned.locked) || overlaps(&path, &live.locked) {
                return Err("in_use");
            }
            try_lock(&root.join(path)).ok_or("in_use")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn successive_caches_can_take_the_same_lock_during_a_child_launch() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = Path::new("workspace/tasks/done");
        fs::create_dir_all(root.path().join(dir))?;
        let mut snap = Snapshot::default();
        snap.worktrees.push(json!({
            "owner":"bot:dev", "task_id":"done", "task_status":"done", "path":"tasks/done/app"
        }));
        let take = || hold(root.path(), dir, &snap, &snap);
        let first = take().unwrap();
        let inherited = first[0].duplicate()?;
        assert_eq!(take().unwrap_err(), "in_use");
        drop(first);
        let second = take().unwrap();
        drop(inherited);
        assert_eq!(take().unwrap_err(), "in_use");
        drop(second);
        assert!(take().is_ok());
        Ok(())
    }

    #[test]
    fn strongest_retention_reason_wins_in_any_row_order() {
        let dir = Path::new("workspace/tasks/shared");
        let mut snap = Snapshot::default();
        assert!(folder(&snap, dir).is_none());
        snap.busy_tasks.insert("running".into());
        for (task, status, info, expected) in [
            ("a", "done", "", State::Closed),
            ("b", "doing", "", State::Open),
            ("c", "done", r#"{"error":"kept"}"#, State::Kept),
            ("running", "done", "", State::Running),
        ] {
            snap.worktrees.push(json!({
                "owner":"bot:dev", "task_id":task, "task_status":status,
                "detail_json":info, "path":format!("tasks/shared/{task}")
            }));
            assert_eq!(folder(&snap, dir).unwrap().state, expected);
            snap.worktrees.reverse();
            assert_eq!(folder(&snap, dir).unwrap().state, expected);
        }
    }
}
