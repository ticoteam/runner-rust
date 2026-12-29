//! A real Git index in an explicitly requested, freshly seeded fixture.
//! Only the constructor runs Git. Later reads compare the captured files,
//! even if a caller has replaced the checkout's config or its .git directory.
use super::{DAY, DiskCleanup, Snapshot, safety};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

type Files = BTreeMap<PathBuf, [u8; 32]>;

struct Checkout {
    files: Files,
    tracked: BTreeSet<PathBuf>,
    ignored: BTreeSet<PathBuf>,
    clear: bool,
}

#[derive(Clone, Default)]
pub struct Evidence {
    checkouts: BTreeMap<PathBuf, Arc<Checkout>>,
    /// Checkouts this cleaner removed itself. Their absence is no surprise.
    reclaimed: BTreeSet<PathBuf>,
}

impl Evidence {
    pub(super) fn lost_checkout(&self, root: &Path, rel: &Path) -> bool {
        self.checkouts.keys().any(|repo| {
            let expected = self.reclaimed.contains(repo)
                && root
                    .join(repo)
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
            !expected
                && (repo.starts_with(rel) || rel.starts_with(repo))
                && !safety::directory(root, &repo.join(".git"))
        })
    }

    pub(super) fn reclaimed(&mut self, removed: &Path) {
        let gone = self.checkouts.keys().filter(|p| p.starts_with(removed));
        self.reclaimed.extend(gone.cloned());
    }

    pub(super) fn git_file_matches(&self, root: &Path, rel: &Path) -> bool {
        self.checkouts.iter().any(|(repo, record)| {
            rel.starts_with(repo.join(".git"))
                && record
                    .files
                    .get(rel)
                    .is_some_and(|hash| fingerprint(&root.join(rel)).as_ref().ok() == Some(hash))
        })
    }

    pub(super) fn confirms(&self, root: &Path, repo: &Path, snap: &Snapshot) -> bool {
        let Some(record) = self.checkouts.get(repo) else {
            return true; // Legacy synthetic checkout. The provider verdict still applies.
        };
        if !record.clear
            || safety::overlaps(repo, &snap.mounts)
            || safety::overlaps(repo, &snap.keep)
            || !safety::directory(root, repo)
            || !snap
                .tracked
                .iter()
                .filter(|p| p.starts_with(repo))
                .eq(record.tracked.iter())
        {
            return false;
        }
        // A preceding removal can only explain a missing ignored build file.
        let Ok(current) = inventory(root, repo) else {
            return false;
        };
        current
            .iter()
            .all(|(p, hash)| record.files.get(p) == Some(hash))
            && record
                .files
                .keys()
                .all(|p| current.contains_key(p) || record.ignored.contains(p))
    }
}

fn fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    let bytes = safety::contents(path, 10 * 1024 * 1024)
        .ok_or_else(|| io::Error::other("unreadable checkout member"))?;
    Ok(Sha256::digest(bytes).into())
}

fn inventory(root: &Path, repo: &Path) -> io::Result<Files> {
    let mut pending = vec![repo.to_owned()];
    let mut files = Files::new();
    let mut remaining = 32_768;
    while let Some(dir) = pending.pop() {
        for entry in root.join(&dir).read_dir()? {
            let entry = entry?;
            if remaining == 0 {
                return Err(io::Error::other("checkout inventory too large"));
            }
            remaining -= 1;
            let rel = dir.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                pending.push(rel);
            } else {
                files.insert(rel, fingerprint(&entry.path())?);
            }
        }
    }
    Ok(files)
}

fn git(repo: &Path, args: &[&str]) -> io::Result<String> {
    let result = Command::new("git")
        .current_dir(repo)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", repo.parent().unwrap_or(repo))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args([
            "-c",
            "user.name=Disk Fixture",
            "-c",
            "user.email=disk@example.invalid",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other("disposable Git operation failed"));
    }
    String::from_utf8(result.stdout).map_err(io::Error::other)
}

fn capture(root: &Path, rel: &Path, snap: &Snapshot) -> io::Result<Checkout> {
    let repo = root.join(rel);
    let invalid = || io::Error::other("invalid disposable checkout");
    let mut parts = rel.iter();
    let workspace = parts.next() == Some(std::ffi::OsStr::new("workspace"));
    let folder = parts
        .next()
        .and_then(|part| part.to_str())
        .unwrap_or_default();
    let task = folder == "tasks"
        && parts
            .next()
            .is_some_and(|n| !n.as_encoded_bytes().starts_with(b"."));
    let data = folder.strip_suffix(".data").is_some_and(|name| {
        ["bot-", "emp-"]
            .iter()
            .any(|prefix| name.strip_prefix(prefix).is_some_and(|id| !id.is_empty()))
    });
    if !safety::seed_path(rel)
        || !workspace
        || !(task || data)
        || !safety::directory(root, rel)
        || safety::overlaps(rel, &snap.mounts)
    {
        return Err(invalid());
    }
    git(&repo, &["init", "--template=", "-b", "main"])?;
    let mut add = vec!["add", "--force", "--"];
    for path in snap.tracked.iter().filter(|p| p.starts_with(rel)) {
        if !snap.files.contains_key(path) {
            return Err(invalid());
        }
        add.push(
            path.strip_prefix(rel)
                .unwrap()
                .to_str()
                .ok_or_else(invalid)?,
        );
    }
    if add.len() == 3 {
        return Err(invalid());
    }
    git(&repo, &add)?;
    git(&repo, &["commit", "-m", "Synthetic disk fixture"])?;
    // Model the last fetch without a remote, push or transport.
    if snap.published.contains(rel) {
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    }
    let names = |args: &[&str]| -> io::Result<BTreeSet<PathBuf>> {
        Ok(git(&repo, args)?
            .split_terminator('\0')
            .map(|p| rel.join(p))
            .collect())
    };
    let tracked = names(&["ls-files", "-z"])?;
    let ignored = names(&["ls-files", "-oz", "--ignored", "--exclude-standard"])?;
    let clear = git(&repo, &["status", "--porcelain", "-z", "-uall"])?.is_empty()
        && ignored.iter().all(|p| {
            p.strip_prefix(rel)
                .ok()
                .and_then(Path::to_str)
                .is_some_and(crate::jobs::generated_path)
        })
        && git(
            &repo,
            &["rev-list", "--count", "HEAD", "--not", "--remotes=origin"],
        )?
        .trim()
            == "0";
    let files = inventory(root, rel)?;
    let old = UNIX_EPOCH + Duration::from_secs(snap.now.saturating_sub(2 * DAY));
    for path in files.keys() {
        fs::File::open(root.join(path))?.set_modified(old)?;
    }
    // Git also leaves empty folders. All of them must carry synthetic dates.
    let mut folders = vec![rel.to_owned()];
    while let Some(folder) = folders.pop() {
        let path = root.join(&folder);
        for entry in path.read_dir()? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(folder.join(entry.file_name()));
            }
        }
        fs::File::open(path)?.set_modified(old)?;
    }
    Ok(Checkout {
        files,
        tracked,
        ignored,
        clear,
    })
}

impl DiskCleanup {
    /// Programmatic opt-in only. Paths name fixture directories, never host repositories.
    /// The initial snapshot supplies the files to seed and which of them to commit.
    pub fn with_checkouts(snap: &Snapshot, paths: &[&str]) -> io::Result<Self> {
        snap.validate()?;
        if paths.len() > 64
            || snap.files.keys().any(|p| {
                p.iter().any(|part| {
                    part.eq_ignore_ascii_case(".git") || part.eq_ignore_ascii_case(".gitmodules")
                })
            })
        {
            return Err(io::Error::other("invalid disposable checkout inventory"));
        }
        let mut disk = Self::new()?;
        safety::seed(disk.root(), snap)?;
        disk.seeded = true;
        for path in paths {
            let rel = Path::new(path);
            if disk
                .evidence
                .checkouts
                .keys()
                .any(|p| p.starts_with(rel) || rel.starts_with(p))
            {
                return Err(io::Error::other("overlapping checkout fixtures"));
            }
            let record = capture(disk.root(), rel, snap)?;
            disk.evidence
                .checkouts
                .insert(rel.to_owned(), Arc::new(record));
        }
        Ok(disk)
    }
}
