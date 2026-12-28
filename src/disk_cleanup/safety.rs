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

const PACKAGE_LIMIT: u64 = 1024 * 1024;
pub(super) const UNFINISHED: &[&str] = &[
    "index.lock",
    "HEAD.lock",
    "config.lock",
    "packed-refs.lock",
    "shallow.lock",
    "locked",
    "MERGE_HEAD",
    "REVERT_HEAD",
    "CHERRY_PICK_HEAD",
    "rebase-apply",
    "rebase-merge",
    "BISECT_LOG",
    "BISECT_START",
    "sequencer",
];

pub(super) fn contents(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    if !file(path) {
        return None;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let input = options.open(path).ok()?;
    let meta = input.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

pub(super) fn text(path: &Path) -> Option<String> {
    String::from_utf8(contents(path, PACKAGE_LIMIT)?).ok()
}

fn wheel_record(dir: &Path, limit: usize, mut accepts: impl FnMut(&str) -> bool) -> bool {
    let Ok(entries) = dir.read_dir() else {
        return false;
    };
    entries.take(limit).flatten().any(|entry| {
        let name = entry.file_name();
        if !name.as_encoded_bytes().ends_with(b".dist-info")
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            return false;
        }
        let record = text(&entry.path().join("RECORD"));
        record.is_some_and(|s| s.lines().any(&mut accepts))
    })
}

fn installed_wheel(site: &Path, path: &Path) -> bool {
    let Ok(member) = path.strip_prefix(site) else {
        return false;
    };
    let Some(bytes) = contents(path, PACKAGE_LIMIT) else {
        return false;
    };
    let size = bytes.len().to_string();
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(bytes));
    let expected = format!("sha256={digest}");
    // Blank fields are allowed for installed files. Reject contradictory
    // evidence even when another row names the same member without a hash.
    let mut listed = false;
    let conflict = wheel_record(site, 512, |line| {
        let mut fields = line.split(',');
        let name = Path::new(fields.next().unwrap_or_default());
        if !relative(name) || name != member {
            return false;
        }
        listed = true;
        let hash_ok = fields.next().is_some_and(|s| s.is_empty() || s == expected);
        let size_ok = fields.next().is_some_and(|s| s.is_empty() || s == size);
        !hash_ok || !size_ok || fields.next().is_some()
    });
    listed && !conflict
}

fn npm_name(member: &Path) -> Option<String> {
    let mut parts = member.iter();
    let first = parts.next()?.to_str()?;
    if first.starts_with('.') {
        return None;
    }
    if first.starts_with('@') {
        return Some(format!("{first}/{}", parts.next()?.to_str()?));
    }
    Some(first.to_owned())
}

// Only the closest installation can account for a file in a temporary tree.
// A cache checksum elsewhere in the tree is insufficient.
fn installed(top: &Path, path: &Path) -> bool {
    for dir in path.ancestors().skip(1).take_while(|p| p.starts_with(top)) {
        match dir.file_name().and_then(|name| name.to_str()) {
            Some("site-packages" | "dist-packages") => {
                return installed_wheel(dir, path);
            }
            Some("node_modules") => {
                let Some(name) = path.strip_prefix(dir).ok().and_then(npm_name) else {
                    return false;
                };
                return text(&dir.join(&name).join("package.json"))
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .is_some_and(|m| m["name"].as_str() == Some(name.as_str()));
            }
            _ => {}
        }
    }
    false
}

fn verified(root: &Path, path: &Path) -> bool {
    let Some(data) = contents(path, PACKAGE_LIMIT) else {
        return false;
    };
    let hash = Sha256::digest(data);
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
            wheel_record(dir, 4096, |line| line.starts_with(&prefix))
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
    let package_file = || match kind {
        Kind::Tmp => installed(top, path),
        Kind::HomeCache | Kind::FinishedTaskCache | Kind::MigratedCache => verified(top, path),
        _ => false,
    };
    if n.starts_with("credentials") || matches!(n, "auth.json" | "hosts.yml") {
        if ((n == "credentials" && is_dir) || (!is_dir && source && n.starts_with("credentials")))
            && checkout()
        {
            return false;
        }
        return is_dir || !package_file();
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
    hint && !checkout() && !package_file()
}

#[derive(Default)]
pub(super) struct Scan {
    pub bytes: u64,
    pub newest: u64,
    pub reason: Option<&'static str>,
    pub repos: Vec<PathBuf>,
    pub bare: bool,
    pub shared: bool,
    pub members: std::collections::BTreeMap<PathBuf, [u8; 32]>,
}

impl Scan {
    fn stop(&mut self, why: &'static str) {
        self.reason.get_or_insert(why);
    }
}

// The fixture's publication decision covers the exact seeded bytes.
// Size and timestamp comparisons alone also accept in-place edits.
fn matches_publication(root: &Path, path: &Path, len: u64, snap: &Snapshot) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let Some(expected) = snap.files.get(rel) else {
        return snap.evidence.git_file_matches(root, rel);
    };
    len == expected.len() as u64 && contents(path, len).as_deref() == Some(expected.as_bytes())
}

// Resolve only inside the disposable fixture, inspecting components in order.
// A missing .git target can be a stale registration. Malformed records,
// symlinks, and references outside the fixture never establish that.
fn scratch_registration(root: &Path, top: &Path, entry: &Path, snap: &Snapshot) -> bool {
    let Some(record) = text(&entry.join("gitdir")) else {
        return false;
    };
    let target = Path::new(record.trim());
    if !target.ends_with(".git") {
        return false;
    }
    let joined = entry.join(target);
    let Ok(relative) = joined.strip_prefix(root) else {
        return false;
    };
    let mut at = PathBuf::new();
    let mut missing = false;
    for part in relative.components() {
        match part {
            Component::Normal(name) => at.push(name),
            Component::CurDir => continue,
            Component::ParentDir if !missing && at.pop() => continue,
            _ => return false,
        }
        if snap.mounts.iter().any(|m| at.starts_with(m)) {
            return false;
        }
        match root.join(&at).symlink_metadata() {
            Ok(m) if m.is_dir() || m.is_file() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => missing = true,
            _ => return false,
        }
    }
    missing || root.join(at).starts_with(top)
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
    if snap.evidence.lost_checkout(root, rel) {
        result.stop("changed");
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
            && result.reason.is_none()
            && matches!(
                kind,
                Kind::FinishedTaskCache | Kind::MigratedCache | Kind::HomeCache
            )
        {
            if let Some(bytes) = contents(&path, 8 * 1024 * 1024) {
                result
                    .members
                    .insert(path.clone(), Sha256::digest(bytes).into());
            } else {
                result.stop("unreadable");
            }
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
            && !(kind == Kind::Tmp
                && meta.is_dir()
                && scratch_registration(root, &top, &path, snap))
        {
            result.stop("linked_worktree");
        }
        if path.parent().is_some_and(|p| p.ends_with(".git"))
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| UNFINISHED.contains(&name))
        {
            // A new lock is also a change to the publication manifest.
            // The live hold is the actionable reason to retain the checkout.
            result.reason = Some("in_use");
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
