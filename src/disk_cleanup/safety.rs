use super::{Kind, Snapshot};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

pub(super) fn relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(super) fn seed_path(path: &Path) -> bool {
    relative(path)
        && path.components().count() <= 32
        && ["tmp", "home", "workspace"]
            .iter()
            .any(|top| path.starts_with(top) && path != Path::new(top))
}

pub(super) fn seed(root: &Path, reading: &Snapshot) -> io::Result<()> {
    let mut touched = BTreeSet::new();
    let old = UNIX_EPOCH + Duration::from_secs(reading.now.saturating_sub(2 * super::DAY));
    for (relative, contents) in &reading.files {
        let mut path = root.to_owned();
        for part in relative.parent().unwrap().iter() {
            path.push(part);
            match fs::create_dir(&path) {
                Ok(()) => {
                    touched.insert(path.clone());
                }
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && path.symlink_metadata()?.is_dir() => {}
                Err(e) => return Err(e),
            }
        }
        path.push(relative.file_name().unwrap());
        let mut file = fs::File::create_new(path)?;
        io::Write::write_all(&mut file, contents.as_bytes())?;
        file.set_modified(old)?;
    }
    #[cfg(unix)]
    for dir in touched {
        fs::File::open(dir)?.set_modified(old)?;
    }
    Ok(())
}

pub(super) fn other_device(snap: &Snapshot, name: &str) -> bool {
    snap.volumes.get(name).is_some_and(|v| v.device != 0)
}

pub(super) fn overlaps(path: &Path, paths: &BTreeSet<PathBuf>) -> bool {
    paths
        .iter()
        .any(|other| path.starts_with(other) || other.starts_with(path))
}

/// Check every directory component from the private root. Never use
/// canonicalization through a link to determine eligibility.
pub(super) fn directory(root: &Path, rel: &Path) -> bool {
    let mut cursor = root.to_path_buf();
    relative(rel)
        && rel.iter().all(|part| {
            cursor.push(part);
            cursor.symlink_metadata().is_ok_and(|m| m.is_dir())
        })
}

pub(super) fn file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

pub(super) fn text(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn verified(root: &Path, path: &Path) -> bool {
    let Some(data) = text(path) else { return false };
    let hash = Sha256::digest(data.as_bytes());
    let hex = format!("{hash:x}");
    let encoded = URL_SAFE_NO_PAD.encode(hash);
    path.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .any(|dir| {
            let Some(name) = path.strip_prefix(dir).ok().and_then(Path::to_str) else {
                return false;
            };
            if text(&dir.join(".cargo-checksum.json"))
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .is_some_and(|m| m["files"][name].as_str() == Some(hex.as_str()))
            {
                return true;
            }
            let prefix = format!("{name},sha256={encoded},");
            fs::read_dir(dir)
                .into_iter()
                .flatten()
                .take(4096)
                .flatten()
                .any(|entry| {
                    entry.file_type().is_ok_and(|kind| kind.is_dir())
                        && entry.file_name().to_string_lossy().ends_with(".dist-info")
                        && text(&entry.path().join("RECORD")).is_some_and(|record| {
                            record.lines().any(|line| line.starts_with(&prefix))
                        })
                })
        })
}

fn suspect(top: &Path, path: &Path, kind: Kind, is_dir: bool) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let n = name.as_str();
    if matches!(
        n,
        "login data"
            | "local state"
            | "cookies"
            | ".credentials.json"
            | ".ssh"
            | ".netrc"
            | ".npmrc"
            | ".git-credentials"
            | ".aws"
            | ".gnupg"
            | ".kube"
            | ".claude"
            | ".codex"
            | ".gemini"
            | ".pi"
            | ".docker"
            | ".mozilla"
    ) || ["id_rsa", "id_ecdsa", "id_ed25519", "id_dsa"]
        .iter()
        .any(|s| n.starts_with(s))
    {
        return true;
    }
    let checkout = || {
        kind == Kind::Tmp
            && path
                .ancestors()
                .skip(1)
                .take_while(|dir| dir.starts_with(top))
                .any(|dir| {
                    dir.join(".git")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() || m.is_dir())
                })
    };
    let source = [".rs", ".ts", ".py", ".pyc", ".py.json", ".md"]
        .iter()
        .any(|ext| n.ends_with(ext));
    if !is_dir
        && path.strip_prefix(top).is_ok_and(|r| {
            r.iter()
                .any(|part| part.eq_ignore_ascii_case("credentials"))
        })
        && !(source && checkout())
    {
        return true;
    }
    if n.starts_with("credentials") || matches!(n, "auth.json" | "hosts.yml") {
        if ((n == "credentials" && is_dir) || (!is_dir && source && n.starts_with("credentials")))
            && checkout()
        {
            return false;
        }
        return is_dir
            || !matches!(
                kind,
                Kind::HomeCache | Kind::FinishedTaskCache | Kind::MigratedCache | Kind::Tmp
            )
            || !verified(top, path);
    }
    if is_dir
        || [
            ".whl", ".crate", ".zip", ".tgz", ".tar.gz", ".rlib", ".rmeta", ".d",
        ]
        .iter()
        .any(|ext| n.ends_with(ext))
    {
        return false;
    }
    let hint =
        n.contains("token") || n.starts_with("id_") || n.ends_with(".pem") || n.ends_with(".key");
    hint && !checkout() && !verified(top, path)
}

#[derive(Default)]
pub(super) struct Scan {
    pub bytes: u64,
    pub newest: u64,
    pub reason: Option<&'static str>,
    pub repos: Vec<PathBuf>,
    pub bare: bool,
    pub shared: bool,
}

impl Scan {
    fn stop(&mut self, why: &'static str) {
        self.reason.get_or_insert(why);
    }
}

// The fixture's publication decision covers the exact seeded bytes.
// Size and timestamp comparisons alone also accept in-place edits.
fn matches_publication(root: &Path, path: &Path, len: u64, snap: &Snapshot) -> bool {
    use std::io::Read;
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let Some(expected) = snap.files.get(rel) else {
        return false;
    };
    if len != expected.len() as u64 {
        return false;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(file) = options.open(path) else {
        return false;
    };
    let mut bytes = Vec::with_capacity(expected.len());
    file.metadata().is_ok_and(|meta| meta.is_file())
        && file.take(len + 1).read_to_end(&mut bytes).is_ok()
        && bytes == expected.as_bytes()
}

pub(super) fn inspect(root: &Path, rel: &Path, kind: Kind, snap: &Snapshot) -> Scan {
    let mut result = Scan::default();
    if !relative(rel) || rel.parent().is_none_or(|p| !directory(root, p)) {
        result.stop("changed");
        return result;
    }
    if overlaps(rel, &snap.mounts)
        || (rel.starts_with("tmp") && other_device(snap, "tmp"))
        || (rel.starts_with("home") && other_device(snap, "home"))
    {
        result.stop("mounted");
        return result;
    }
    if overlaps(rel, &snap.keep) {
        result.stop("credential_name");
        return result;
    }
    if overlaps(rel, &snap.locked) || snap.held.as_ref().is_some_and(|h| overlaps(rel, h)) {
        result.stop("in_use");
    }
    let top = root.join(rel);
    let mut queue = vec![top.clone()];
    let mut remaining = 2_000_000;
    #[cfg(unix)]
    let Ok(base) = root.symlink_metadata() else {
        result.stop("unreadable");
        return result;
    };
    while let Some(path) = queue.pop() {
        if remaining == 0 {
            result.stop("too_many_entries");
            break;
        }
        remaining -= 1;
        let Ok(meta) = path.symlink_metadata() else {
            result.stop("unreadable");
            continue;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != base.dev() {
                result.stop("mounted");
                continue;
            }
            if meta.uid() != base.uid() {
                result.stop("foreign_owner");
            }
            if meta.is_file() && meta.nlink() > 1 {
                result.shared = true;
            } else if meta.is_file() {
                result.bytes = result
                    .bytes
                    .saturating_add(meta.blocks().saturating_mul(512));
            }
        }
        #[cfg(not(unix))]
        if meta.is_file() {
            result.bytes = result.bytes.saturating_add(meta.len());
        }
        if let Some(stamp) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        {
            result.newest = result.newest.max(stamp.as_secs());
        } else {
            result.stop("unreadable");
        }
        if meta.is_symlink() {
            result.stop("credential_name");
            continue;
        }
        if !meta.is_dir() && !meta.is_file() {
            result.stop("live_file");
            continue;
        }
        if suspect(&top, &path, kind, meta.is_dir()) {
            result.stop("credential_name");
        }
        if meta.is_file()
            && matches!(
                kind,
                Kind::OrphanedBotData
                    | Kind::IdleSessionWorktree
                    | Kind::MovedSessionWorktree
                    | Kind::Tmp
            )
            && result.reason.is_none()
            && !matches_publication(root, &path, meta.len(), snap)
        {
            result.stop("changed");
        }
        if path.ends_with(".git") {
            let repo = path
                .parent()
                .unwrap()
                .strip_prefix(root)
                .unwrap()
                .to_path_buf();
            result.repos.push(repo);
            if !matches!(
                kind,
                Kind::Tmp
                    | Kind::OrphanedBotData
                    | Kind::IdleSessionWorktree
                    | Kind::MovedSessionWorktree
            ) {
                result.stop("git_checkout");
            }
        }
        if path
            .parent()
            .is_some_and(|parent| parent.ends_with(".git/worktrees"))
        {
            result.stop("linked_worktree");
        }
        if path.ends_with(".git/index.lock")
            || path.ends_with(".git/MERGE_HEAD")
            || path.ends_with(".git/rebase-merge")
        {
            result.stop("in_use");
        }
        if meta.is_dir() {
            let Ok(entries) = path.read_dir() else {
                result.stop("unreadable");
                continue;
            };
            let mut markers = 0;
            for entry in entries {
                let Ok(entry) = entry else {
                    result.stop("unreadable");
                    continue;
                };
                if matches!(
                    entry.file_name().to_str(),
                    Some("HEAD" | "refs" | "objects")
                ) {
                    markers += 1;
                }
                if queue.len() >= remaining {
                    result.stop("too_many_entries");
                    break;
                }
                queue.push(entry.path());
            }
            if markers == 3
                && !path
                    .strip_prefix(&top)
                    .unwrap()
                    .iter()
                    .any(|part| part == ".git")
            {
                result.bare = true;
                result.stop("git_checkout");
            }
        }
    }
    result
}
