//! Ordinary files in a disposable directory, laid out like a cgroup tree.
//! The machine's own cgroups, processes and service manager are never read.
//!
//! `cgroup/<path>/` holds the control files of one simulated group and
//! `failed/<unit>` holds the recorded result of a scope which has ended.
use super::scope::{self, Owned, WORK_SLICE};
use crate::state;
use anyhow::{Result, ensure};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

const LARGEST: u64 = 64 * 1024;

#[derive(Clone, Debug)]
pub struct Fixture(PathBuf);

/// The cgroup v2 path in a process's membership text.
pub fn membership(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
}

pub fn in_unit(text: &str, unit: &str) -> bool {
    membership(text)
        .and_then(|path| path.rsplit_once('/'))
        .is_some_and(|(_, last)| last == unit)
}

/// Processes killed in this group. Unreadable evidence is not a kill.
pub fn oom_kills(events: &str) -> u64 {
    events
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0)
}

impl Fixture {
    pub fn open(root: &Path) -> Result<Self> {
        ensure!(!root.is_symlink(), "invalid turn limits fixture");
        Ok(Self(state::temporary(root)?))
    }

    // Check each component before descending, so neither a link nor a parent
    // reference in the simulated path can leave the fixture.
    fn group(&self, path: &str) -> Result<PathBuf, String> {
        let mut dir = self.0.join("cgroup");
        let parts = Path::new(path.trim_start_matches('/'));
        for part in std::iter::once(None).chain(parts.components().map(Some)) {
            match part {
                None => {}
                Some(Component::Normal(name)) => dir.push(name),
                Some(_) => return Err(format!("{path} is not a cgroup path")),
            }
            if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err(format!("{path} has no cgroup"));
            }
        }
        Ok(dir)
    }

    fn text(path: &Path) -> Option<String> {
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > LARGEST {
            return None;
        }
        fs::read_to_string(path).ok()
    }

    pub fn read(&self, group: &str, file: &str) -> Result<String, String> {
        Self::text(&self.group(group)?.join(file))
            .map(|text| text.trim().to_owned())
            .ok_or_else(|| format!("{group}/{file} cannot be read"))
    }

    /// The memory this group may hold, or why it is no ceiling. Swap or an
    /// unlimited number of processes would let its contents exceed it.
    pub fn ceiling(&self, group: &str) -> Result<u64, String> {
        let finite = |file| {
            let text = self.read(group, file)?;
            text.parse::<u64>()
                .map_err(|_| format!("{group}/{file} is {text:?}"))
        };
        if finite("memory.swap.max")? != 0 {
            return Err(format!("{group} may use swap"));
        }
        finite("pids.max")?;
        match finite("memory.max")? {
            0 => Err(format!("{group} may use no memory")),
            bytes => Ok(bytes),
        }
    }

    /// Check the process is in `unit`, directly below a bounded work slice.
    pub fn contained(&self, process: &str, unit: &str) -> Result<(), String> {
        let path = membership(process).ok_or("it has no cgroup (v2)")?;
        let parent = path
            .rsplit_once('/')
            .filter(|(parent, last)| *last == unit && parent.rsplit('/').next() == Some(WORK_SLICE))
            .map(|(parent, _)| parent)
            .ok_or_else(|| format!("it is in {path}, not in {WORK_SLICE}"))?;
        self.ceiling(parent).map(drop)
    }

    /// A scope still present in `parent` which has already lost a process.
    pub(super) fn killed(&self, parent: &str, owned: &Owned) -> bool {
        self.group(parent).is_ok_and(|dir| {
            names(&dir)
                .iter()
                .filter(|name| owned.contains(name))
                .any(|name| {
                    self.read(&format!("{parent}/{name}"), "memory.events")
                        .is_ok_and(|events| oom_kills(&events) > 0)
                })
        })
    }

    /// Consume every record which `matching` selects. True if any of them
    /// ended at its memory limit.
    fn take(&self, matching: impl Fn(&str) -> bool) -> bool {
        let dir = self.0.join("failed");
        if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            return false;
        }
        let mut killed = false;
        for name in names(&dir).iter().filter(|name| matching(name)) {
            let path = dir.join(name);
            if let Some(result) = Self::text(&path) {
                killed |= result.trim() == "oom-kill";
                let _ = fs::remove_file(path);
            }
        }
        killed
    }

    pub(super) fn take_failed(&self, owned: &Owned) -> bool {
        self.take(|name| owned.contains(name))
    }

    /// Records of an earlier runner say nothing about this one's turns.
    pub(super) fn forget_failed(&self) {
        self.take(scope::ours);
    }
}

fn names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}
