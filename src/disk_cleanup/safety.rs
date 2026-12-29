use super::{Kind, Snapshot, boundaries::holds, protected};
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

fn installed_wheel(site: &Path, path: &Path, is_dir: bool) -> bool {
    let Ok(member) = path.strip_prefix(site) else {
        return false;
    };
    if is_dir {
        // Files below are still checked one by one.
        return wheel_record(site, 512, |line| {
            let name = Path::new(line.split(',').next().unwrap_or_default());
            relative(name) && name != member && name.starts_with(member)
        });
    }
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
fn installed(top: &Path, path: &Path, is_dir: bool) -> bool {
    if !path.symlink_metadata().is_ok_and(|m| !m.is_symlink()) {
        return false;
    }
    for dir in path.ancestors().skip(1).take_while(|p| p.starts_with(top)) {
        match dir.file_name().and_then(|name| name.to_str()) {
            Some("site-packages" | "dist-packages") => {
                return installed_wheel(dir, path, is_dir);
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

/// Whether an unpacked package surrounds the file. Packages ship sources and
/// certificates with token or key names. This never excuses a sign-in name.
/// A candidate may itself be the container, so its last two names count.
fn packaged(top: &Path, path: &Path) -> bool {
    if path == top || !path.starts_with(top) {
        return false;
    }
    let skip = top.components().count().saturating_sub(2);
    let folders: Vec<_> = path
        .parent()
        .into_iter()
        .flat_map(Path::iter)
        .skip(skip)
        .map(|part| part.to_string_lossy().to_lowercase())
        .collect();
    folders.iter().enumerate().any(|(at, folder)| {
        let below = &folders[at + 1..];
        match folder.as_str() {
            "site-packages" | "dist-packages" => true,
            "node_modules" | "archive-v0" => !below.is_empty(),
            // registry/src/<index>/<crate>
            "registry" => below.len() >= 3 && below[0] == "src",
            _ => false,
        }
    })
}

fn publication<'a>(rel: &Path, snap: &'a Snapshot) -> Option<&'a Path> {
    snap.published
        .iter()
        .filter(|repo| rel.starts_with(repo))
        .max_by_key(|repo| repo.components().count())
        .map(PathBuf::as_path)
}

/// In a published checkout a tracked name is already at origin, and Git names
/// refs and logs after branches. Eligibility later requires the verdict to
/// hold for every checkout, and the bytes to match it.
fn vouched(repo: &Path, rel: &Path, snap: &Snapshot) -> bool {
    match rel.strip_prefix(repo.join(".git")) {
        Ok(own) => own
            .iter()
            .any(|part| ["refs", "logs", "objects"].iter().any(|name| part == *name)),
        Err(_) => snap.tracked.iter().any(|file| file.starts_with(rel)),
    }
}

fn suspect(
    root: &Path,
    top: &Path,
    path: &Path,
    kind: Kind,
    is_dir: bool,
    snap: &Snapshot,
) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let repo = (kind == Kind::OrphanedBotData)
        .then(|| publication(rel, snap))
        .flatten();
    // What a published checkout does not track is its build output.
    let cache = repo.is_some()
        || matches!(
            kind,
            Kind::HomeCache | Kind::FinishedTaskCache | Kind::MigratedCache
        );
    secret_name(top, path, kind, is_dir, cache)
        && !repo.is_some_and(|repo| vouched(repo, rel, snap))
}

/// Whether a folder from `top` down to the entry's own holds a repository.
fn in_checkout(top: &Path, path: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(top))
        .any(|dir| {
            dir.join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() || m.is_dir())
        })
}

/// Whether the entry is, or is inside, a checkout's own `credentials` folder.
/// One that ships inside an installed package is the package's.
fn credential_source(top: &Path, path: &Path, is_dir: bool) -> bool {
    path.ancestors()
        .skip(usize::from(!is_dir))
        .take_while(|dir| *dir != top && dir.starts_with(top))
        .any(|dir| {
            dir.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("credentials"))
                && in_checkout(top, dir)
                && !installed(top, dir, true)
        })
}

fn secret_name(top: &Path, path: &Path, kind: Kind, is_dir: bool, cache: bool) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let n = name.as_str();
    let source = [".rs", ".ts", ".py", ".pyc", ".py.json", ".md"]
        .iter()
        .any(|ext| n.ends_with(ext))
        && file(path);
    let own_source = kind == Kind::Tmp && credential_source(top, path, is_dir);
    // Only folders and source files belong there. A link, a data file or a
    // package unpacked inside it could be a saved sign-in.
    if own_source && !is_dir && !source {
        return true;
    }
    let in_temp_package = || kind == Kind::Tmp && !own_source && installed(top, path, is_dir);
    if n == "cookies" {
        // Packages have source folders by this name. A file is a browser's.
        return !(is_dir && in_temp_package());
    }
    if matches!(
        n,
        "login data"
            | "local state"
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
    let checkout = || kind == Kind::Tmp && in_checkout(top, path);
    if !is_dir
        && path.strip_prefix(top).is_ok_and(|r| {
            r.iter()
                .any(|part| part.eq_ignore_ascii_case("credentials"))
        })
        && !(source && checkout())
        && !in_temp_package()
    {
        return true;
    }
    let package_file = || in_temp_package() || (cache && verified(top, path));
    if n.starts_with("credentials") || matches!(n, "auth.json" | "hosts.yml") {
        if ((n == "credentials" && is_dir) || (!is_dir && source && n.starts_with("credentials")))
            && checkout()
        {
            return false;
        }
        return !package_file();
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
    hint && !checkout() && !(cache && packaged(top, path)) && !package_file()
}

#[derive(Default)]
pub(super) struct Scan {
    pub bytes: u64,
    pub newest: u64,
    pub reason: Option<&'static str>,
    pub repos: Vec<PathBuf>,
    pub bares: Vec<PathBuf>,
    pub links: Vec<PathBuf>,
    /// Part of the tree was not seen, so the repository lists may be short.
    pub incomplete: bool,
    pub shared: bool,
    pub members: std::collections::BTreeMap<PathBuf, [u8; 32]>,
}

impl Scan {
    fn stop(&mut self, why: &'static str) {
        self.incomplete |= matches!(why, "unreadable" | "too_many_entries" | "mounted");
        self.reason.get_or_insert(why);
    }
}

// The fixture's publication decision covers the exact seeded bytes.
// Size and timestamp comparisons alone also accept in-place edits.
pub(super) fn matches_publication(root: &Path, path: &Path, len: u64, snap: &Snapshot) -> bool {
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
    inspect_capped(root, rel, kind, snap, 2_000_000)
}

fn inspect_capped(
    root: &Path,
    rel: &Path,
    kind: Kind,
    snap: &Snapshot,
    mut remaining: usize,
) -> Scan {
    let mut result = Scan::default();
    if !relative(rel) || rel.parent().is_none_or(|p| !directory(root, p)) {
        result.stop("changed");
        return result;
    }
    if snap.mounts_unknown {
        result.stop("unreadable");
        return result;
    }
    if overlaps(rel, &snap.mounts)
        || (rel.starts_with("tmp") && other_device(snap, "tmp"))
        || (rel.starts_with("home") && other_device(snap, "home"))
    {
        result.stop("mounted");
        return result;
    }
    if protected::refuses(rel, snap) {
        result.stop("protected");
        return result;
    }
    if snap.evidence.lost_checkout(root, rel) {
        result.stop("changed");
        return result;
    }
    if overlaps(rel, &snap.locked) || snap.held.as_ref().is_some_and(|h| holds(rel, h)) {
        result.stop("in_use");
    }
    let top = root.join(rel);
    let mut queue = vec![top.clone()];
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
            // Removing a link never reaches its target. What it leads to
            // can still show that the tree is someone's profile.
            let member = path.strip_prefix(root).unwrap_or(&path);
            if path == top || matches!(kind, Kind::IdleSessionWorktree | Kind::MovedSessionWorktree)
            {
                result.stop("changed");
            } else if member.iter().any(|part| part == ".git") {
                result.stop("git_checkout");
            } else if suspect(root, &top, &path, kind, false, snap) {
                result.stop("credential_name");
            } else if let Some(target) = protected::harmless_link(root, &path, snap) {
                result.links.push(member.to_owned());
                result
                    .members
                    .insert(path.clone(), Sha256::digest(target).into());
            } else {
                result.stop("credential_name");
            }
            continue;
        }
        if !meta.is_dir() && !meta.is_file() {
            result.stop("live_file");
            continue;
        }
        if suspect(root, &top, &path, kind, meta.is_dir(), snap) {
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
                result
                    .bares
                    .push(path.strip_prefix(root).unwrap().to_owned());
                result.stop("git_checkout");
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_cap_keeps_a_tree_the_scan_could_not_finish() {
        let area = tempfile::tempdir().unwrap();
        fs::create_dir_all(area.path().join("tmp/many")).unwrap();
        let mut snap = Snapshot::default();
        for n in 0..10 {
            let rel = PathBuf::from(format!("tmp/many/{n}"));
            fs::write(area.path().join(&rel), "x").unwrap();
            snap.files.insert(rel, "x".into());
        }
        let scan = |cap| inspect_capped(area.path(), Path::new("tmp/many"), Kind::Tmp, &snap, cap);
        assert_eq!(scan(11).reason, None);
        let short = scan(5);
        assert_eq!(short.reason, Some("too_many_entries"));
        assert!(short.incomplete);
    }

    #[test]
    fn package_containers_need_a_package_between_them_and_the_file() {
        for (top, file, expected) in [
            ("/r/app/node_modules", "postcss/tokenize.js", true),
            ("/r/app/node_modules", "server.pem", false),
            ("/r/app/.venv", "lib/site-packages/certifi/cacert.pem", true),
            ("/r/home/.cache/uv", "archive-v0/abc/cacert.pem", true),
            ("/r/home/.cache/uv", "archive-v0/cacert.pem", false),
            ("/r/.cargo/registry/src", "index/crate/tokens.rs", true),
            ("/r/.cargo/registry/src", "index/tokens.rs", false),
            ("/r/app/target", "debug/token.json", false),
        ] {
            let top = Path::new(top);
            assert_eq!(packaged(top, &top.join(file)), expected, "{file}");
        }
    }
}
