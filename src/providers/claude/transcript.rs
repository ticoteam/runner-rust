//! Decide whether a kept Claude still holds the whole conversation. A person
//! can resume the same session in a terminal while the process is idle. Going
//! on in that process would then fork or overwrite what they added.
use super::*;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// One line can exceed 100 KB. Read further back only when the first tail
/// holds none of the process's own messages.
const TAILS: [u64; 2] = [2 << 20, 32 << 20];

const STOPPED: &str = "[Request interrupted by user]";
const STOPPED_TOOL: &str = "[Request interrupted by user for tool use]";
const REFUSED_TOOL: &str = "The user doesn't want to proceed with this tool use.";

/// An owned check, so the file can be read away from the async workers and
/// without borrowing the adapter.
pub struct TranscriptCheck {
    home: PathBuf,
    session: String,
    said: HashSet<String>,
}

impl Adapter {
    /// Note a main session message this process emitted, including one that
    /// the current turn does not use.
    pub(super) fn claude_said(&mut self, frame: &Value) {
        if matches!(string(&frame["type"]), "user" | "assistant")
            && string(&frame["parent_tool_use_id"]).is_empty()
            && let Some(uuid) = frame["uuid"].as_str()
        {
            self.claude_meter.said.insert(uuid.to_owned());
        }
    }

    /// The check to pass before keeping this process and again before giving
    /// it another turn. `home` is the HOME it was started with. None means
    /// it emitted no message that a transcript could be compared with.
    pub fn claude_transcript(&self, home: &Path) -> Option<TranscriptCheck> {
        let said = &self.claude_meter.said;
        (self.runtime == Runtime::Claude && !said.is_empty()).then(|| TranscriptCheck {
            home: home.to_owned(),
            session: self.thread.clone().unwrap_or_default(),
            said: said.clone(),
        })
    }
}

impl TranscriptCheck {
    /// True if the process must be replaced. A transcript that cannot be
    /// found, read or matched to the process counts as changed: a cold start
    /// costs seconds, while a stale process can lose someone's work.
    /// This blocks on file reads of up to 34 MiB.
    pub fn missed(&self) -> bool {
        let Some(mut file) = self.open() else {
            return true;
        };
        for limit in TAILS {
            let Ok(tail) = Tail::read(&mut file, limit) else {
                return true;
            };
            if let Some(changed) = tail.changed_after(&self.said) {
                return changed;
            }
            if tail.whole {
                break;
            }
        }
        true
    }

    /// Only this session's own file is ever opened. The provider supplies
    /// the name, so it must not lead to another folder.
    fn open(&self) -> Option<File> {
        let name = format!("{}.jsonl", self.session);
        if Path::new(&name).file_name() != Some(name.as_ref()) {
            return None;
        }
        find(&self.home, name.as_ref())
    }
}

/// Without a no-follow open, no transcript can be trusted.
#[cfg(not(unix))]
fn find(_: &Path, _: &std::ffi::OsStr) -> Option<File> {
    None
}

#[cfg(unix)]
use unix::find;

#[cfg(unix)]
mod unix {
    use std::{
        ffi::{CString, OsStr},
        fs::File,
        io::{Error, ErrorKind, Result},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
        path::Path,
    };

    /// More project folders than this count as unreadable.
    const PROJECTS: usize = 4096;

    /// Open one component beneath an open folder, never through a link.
    fn child(dir: &File, name: &OsStr, flags: i32) -> Result<File> {
        let name = CString::new(name.as_bytes())?;
        // Reading is the default mode. O_NONBLOCK keeps a pipe from waiting.
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: the borrowed folder and the NUL-terminated name live
        // through openat. No caller passes O_CREAT.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: openat returned a fresh descriptor now owned by this File.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// Find `name` in the one project folder that has it. The runner chose
    /// `home`, but anything below it could have been replaced with a link.
    pub(super) fn find(home: &Path, name: &OsStr) -> Option<File> {
        let mut projects = File::open(home).ok()?;
        for part in [".claude", "projects"] {
            projects = child(&projects, part.as_ref(), libc::O_DIRECTORY).ok()?;
        }
        let mut found = None;
        // This listing only suggests names. Each is opened from `projects`.
        let entries = std::fs::read_dir(home.join(".claude/projects")).ok()?;
        for (seen, entry) in entries.enumerate() {
            if seen == PROJECTS {
                return None;
            }
            let project = entry.ok()?.file_name();
            // Skip plain files and linked folders.
            let Ok(folder) = child(&projects, &project, libc::O_DIRECTORY) else {
                continue;
            };
            let file = match child(&folder, name, 0) {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            // A hard link or a second copy leaves the real one in doubt.
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.nlink() != 1 || found.replace(file).is_some() {
                return None;
            }
        }
        found
    }
}

/// The end of a transcript.
struct Tail {
    bytes: Vec<u8>,
    whole: bool,
}

impl Tail {
    fn read(file: &mut File, limit: u64) -> std::io::Result<Self> {
        let size = file.metadata()?.len();
        let whole = size <= limit;
        // Include the byte before the limit. If it is a newline, the first
        // line inside the limit is complete.
        let start = if whole { 0 } else { size - limit - 1 };
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(size - start).read_to_end(&mut bytes)?;
        Ok(Self { bytes, whole })
    }

    /// Complete lines, newest first. A line cut by the limit is skipped, and
    /// so is a last line that Claude has not finished writing.
    fn lines(&self) -> impl Iterator<Item = &[u8]> {
        let newline = |byte: &u8| *byte == b'\n';
        let end = self.bytes.iter().rposition(newline).unwrap_or(0);
        let start = if self.whole {
            0
        } else {
            self.bytes.iter().position(newline).map_or(end, |i| i + 1)
        };
        self.bytes
            .get(start..end)
            .unwrap_or_default()
            .rsplit(newline)
            .filter(|line| !line.is_empty())
    }

    /// Whether anyone else went on after the newest message in `said`. None
    /// if no such message is here, since everything may predate the process.
    fn changed_after(&self, said: &HashSet<String>) -> Option<bool> {
        let mut stops = Stops::default();
        let mut changed = false;
        for line in self.lines() {
            let Ok(row) = serde_json::from_str::<Value>(&String::from_utf8_lossy(line)) else {
                continue;
            };
            let Some(uuid) = message_id(&row) else {
                continue;
            };
            if said.contains(uuid) {
                return Some(changed);
            }
            let injected = ["isSidechain", "isMeta", "isCompactSummary"]
                .iter()
                .any(|flag| row[*flag] == true);
            changed |= !injected && !stops.covers(&row);
        }
        None
    }
}

fn message_id(row: &Value) -> Option<&str> {
    let content = &row["message"]["content"];
    let message = match string(&row["type"]) {
        "assistant" => content.is_array(),
        "user" => content.is_array() || content.is_string(),
        _ => false,
    };
    row["uuid"].as_str().filter(|_| message)
}

/// Rows that a stop leaves at the end of a transcript, read newest first. The
/// runner can cause these itself, so they do not show that anyone went on.
#[derive(Default)]
struct Stops {
    in_tool: bool,
}

impl Stops {
    fn covers(&mut self, row: &Value) -> bool {
        if row["type"] != "user" {
            return false;
        }
        let content = &row["message"]["content"];
        if let Some(text) = content.as_str() {
            self.in_tool |= text == STOPPED_TOOL;
            return matches!(text, STOPPED | STOPPED_TOOL);
        }
        let blocks = list(content);
        if blocks.is_empty() {
            return false;
        }
        let marker = |block: &Value| {
            block["type"] == "text" && matches!(string(&block["text"]), STOPPED | STOPPED_TOOL)
        };
        if blocks.iter().all(marker) {
            self.in_tool |= blocks.iter().any(|block| block["text"] == STOPPED_TOOL);
            return true;
        }
        // A stop during a tool call first refuses the calls it cut off.
        self.in_tool
            && blocks.iter().all(|block| {
                block["type"] == "tool_result"
                    && block["is_error"] == true
                    && string(&block["content"]).starts_with(REFUSED_TOOL)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tail_skips_a_cut_first_line_and_an_unfinished_last_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.jsonl");
        // The unfinished line has 5 bytes, "gamma" 6 and "beta" 5.
        std::fs::write(&path, "alpha\nbeta\ngamma\ndelta").unwrap();
        for (limit, whole, expected) in [
            (1024, true, vec!["gamma", "beta", "alpha"]),
            (22, true, vec!["gamma", "beta", "alpha"]),
            (18, false, vec!["gamma", "beta"]),
            (16, false, vec!["gamma", "beta"]),
            (15, false, vec!["gamma"]),
            (11, false, vec!["gamma"]),
            (10, false, vec![]),
            (3, false, vec![]),
        ] {
            let tail = Tail::read(&mut File::open(&path).unwrap(), limit).unwrap();
            let lines: Vec<_> = tail
                .lines()
                .map(|line| std::str::from_utf8(line).unwrap())
                .collect();
            assert_eq!((tail.whole, lines), (whole, expected), "{limit}");
        }
        for text in ["", "unfinished"] {
            std::fs::write(&path, text).unwrap();
            let tail = Tail::read(&mut File::open(&path).unwrap(), 1024).unwrap();
            assert_eq!(tail.lines().count(), 0);
        }
    }
}
