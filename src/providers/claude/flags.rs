//! Which optional Claude features a launch may use. Claude Code refuses the
//! whole command over one unknown option, so its own version line decides.
//! Callers supply that line. Nothing here starts a process.
use super::{Adapter, string};
use crate::providers::claude_models::{Release, VersionOutput, own_version};
use std::{
    collections::HashMap,
    ffi::OsString,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

const EFFORT: Release = [2, 1, 38];
const TITLE: Release = [2, 1, 76];
const THINKING_DISPLAY: Release = [2, 1, 94];
const STEER: Release = [2, 1, 296];

// A cold disk can delay the version line by several seconds. Reading that as
// unknown would turn every feature off.
const VERSION_WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
pub(super) struct Features {
    pub effort: bool,
    pub title: bool,
    pub thinking_display: bool,
    pub steer: bool,
}

impl Features {
    /// A wrapper's number or an unreadable version enables nothing.
    fn from_output(output: &str) -> Self {
        let release = own_version(output);
        let since = |first: Release| release.is_some_and(|installed| installed >= first);
        Self {
            effort: since(EFFORT),
            title: since(TITLE),
            thinking_display: since(THINKING_DISPLAY),
            steer: since(STEER),
        }
    }
}

impl Adapter {
    /// Replay fixtures record no version. Their explicit capability fields
    /// apply only when the version field is absent, not when it is unknown.
    pub(super) fn claude_features(&self) -> Features {
        match self.settings["synthetic_integrations"].get("claude_version") {
            Some(output) => Features::from_output(string(output)),
            None => Features {
                effort: self.settings["supports_effort"] != false,
                title: false,
                thinking_display: self.settings["thinking_display"] == true,
                steer: true,
            },
        }
    }

    /// Any user on the computer can read a command line. Use the bot's name,
    /// never the task title, and leave a resumed session's name alone.
    pub(super) fn claude_title(&self) -> Option<String> {
        let bot = self.setting("bot", "");
        (!self.confirmed && !bot.is_empty() && self.claude_features().title)
            .then(|| format!("Tico {bot}"))
    }

    /// One cache serves every turn. `search_path` has the form of `PATH`.
    pub fn claude_versions(search_path: impl Into<OsString>) -> VersionCache {
        VersionCache {
            search_path: search_path.into(),
            known: Mutex::default(),
        }
    }
}

/// Changes when an update or rollback replaces the file at the same path.
#[derive(Debug, PartialEq)]
struct Stamp {
    file: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn executable(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

struct Known {
    stamp: Option<Stamp>,
    output: String,
}

/// Version output by full command, valid while the first word still names
/// the same file. A launcher in front of Claude is stamped as itself.
pub struct VersionCache {
    search_path: OsString,
    known: Mutex<HashMap<Vec<String>, Known>>,
}

impl VersionCache {
    fn known(&self) -> MutexGuard<'_, HashMap<Vec<String>, Known>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stamp(&self, command: &[String]) -> Option<Stamp> {
        let name = command.first()?;
        let found = if name.contains('/') {
            Some(PathBuf::from(name)).filter(|file| executable(file))
        } else {
            std::env::split_paths(&self.search_path)
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(|dir| dir.join(name))
                .find(|file| executable(file))
        };
        let file = found?.canonicalize().ok()?;
        let facts = file.metadata().ok()?;
        Some(Stamp {
            file,
            device: facts.dev(),
            inode: facts.ino(),
            size: facts.size(),
            modified: (facts.mtime(), facts.mtime_nsec()),
            changed: (facts.ctime(), facts.ctime_nsec()),
        })
    }

    /// Readiness calls this with every fresh reading. A failed one is no
    /// evidence, so the earlier record stays.
    pub async fn probe(
        &self,
        command: &[String],
        reading: impl Future<Output = VersionOutput>,
    ) -> String {
        // Stamp first. A file replaced during the reading then fails the
        // comparison at launch and cannot borrow the old file's version.
        let stamp = self.stamp(command);
        let output = finish(reading).await;
        if !output.is_empty() {
            self.keep(command, stamp, &output);
        }
        output
    }

    /// The version for a launch. `read` runs only when no record matches the
    /// current file. Its failure is kept too, so an unreadable command does
    /// not cost each turn another wait.
    pub async fn launch<F>(&self, command: &[String], read: impl FnOnce() -> F) -> String
    where
        F: Future<Output = VersionOutput>,
    {
        let stamp = self.stamp(command);
        let hit = self
            .known()
            .get(command)
            .filter(|known| known.stamp == stamp)
            .map(|known| known.output.clone());
        if let Some(output) = hit {
            return output;
        }
        let output = finish(read()).await;
        self.keep(command, stamp, &output);
        output
    }

    fn keep(&self, command: &[String], stamp: Option<Stamp>, output: &str) {
        let output = output.to_owned();
        self.known()
            .insert(command.to_vec(), Known { stamp, output });
    }
}

/// Keep every line, because a launcher may print its own version first.
async fn finish(reading: impl Future<Output = VersionOutput>) -> String {
    let Ok(printed) = tokio::time::timeout(VERSION_WAIT, reading).await else {
        return String::new();
    };
    if !printed.success {
        return String::new();
    }
    let text = if printed.stdout.is_empty() {
        printed.stderr
    } else {
        printed.stdout
    };
    text.trim().to_owned()
}
