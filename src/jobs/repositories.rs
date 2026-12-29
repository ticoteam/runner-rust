//! Address handling is separate from transport. Even a valid HTTPS address
//! can never become a Git argument in this local experiment.
use super::{
    Jobs, digest,
    process::{git, git_status},
    storage::{directory, inside, read, save},
};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

mod mirror;
mod refresh;
mod repair;
pub(super) use refresh::Fetch;

fn shorthand(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !matches!(name, "" | "." | "..")
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub fn address(value: &str) -> Result<String> {
    ensure!(
        !value.is_empty()
            && value.len() <= 200
            && !value
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace()),
        "invalid Git address"
    );
    if shorthand(value) {
        return Ok(format!("https://github.com/{value}.git"));
    }
    let url = Regex::new(
        r"^(?:https://[A-Za-z0-9.-]+(?::\d+)?/|ssh://(?:[\w.-]+@)?[A-Za-z0-9.-]+(?::\d+)?/|file://(?:localhost)?/)[^#?]*$",
    )?;
    let scp = Regex::new(r"^(?:[A-Za-z0-9_.-]+@)?[A-Za-z0-9.-]+:[A-Za-z0-9_./-]+$")?;
    ensure!(
        url.is_match(value) || (!value.contains("://") && scp.is_match(value)),
        "invalid Git address"
    );
    Ok(value.to_owned())
}

pub fn github_origin(url: &str, name: &str) -> bool {
    if !shorthand(name) {
        return false;
    }
    let url = url.trim().to_ascii_lowercase();
    let clean = url.trim_end_matches('/');
    [
        "https://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
    ]
    .iter()
    .any(|prefix| {
        clean.strip_prefix(*prefix).is_some_and(|tail| {
            tail.eq_ignore_ascii_case(name)
                || tail
                    .strip_suffix(".git")
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
        })
    })
}

pub fn folder(value: &str) -> Result<String> {
    let url = address(value)?;
    if shorthand(value) {
        return Ok(value.replace('/', "__"));
    }
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/').unwrap_or_default().1,
        None => url.split_once(':').unwrap_or_default().1,
    }
    .trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut tail: Vec<_> = path.rsplit('/').take(2).collect();
    tail.reverse();
    let slug: String = tail
        .join("__")
        .chars()
        .take(100)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || "-_.".contains(ch) {
                ch
            } else {
                '-'
            }
        })
        .collect();
    Ok(format!(
        "{}-{}",
        if slug.is_empty() { "repo" } else { &slug },
        &digest(&url)[..12]
    ))
}

#[derive(Clone)]
pub(super) struct Repository {
    pub name: String,
    pub source: PathBuf,
    pub mirror: PathBuf,
    pub base: PathBuf,
    pub workspace: PathBuf,
    metadata: PathBuf,
}

pub(super) fn text(path: &Path) -> Result<&str> {
    path.to_str().context("non-UTF8 fixture path")
}

pub(super) fn revision(sha: &str) -> Result<&str> {
    ensure!(
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid commit"
    );
    Ok(sha)
}

pub(super) fn put_files(root: &Path, files: &Value) -> Result<()> {
    let files = files.as_object().context("expected fixture file map")?;
    ensure!(files.len() <= 1000, "too many files");
    let mut bytes = 0;
    for (name, data) in files {
        let dest = inside(root, name)?;
        if data.is_null() {
            ensure!(dest.is_file(), "only files may be deleted");
            fs::remove_file(dest)?;
        } else {
            let data = data.as_str().context("file must contain text")?;
            bytes += data.len();
            ensure!(bytes <= 10_000_000, "files too large");
            let parent = dest.parent().unwrap();
            fs::create_dir_all(parent)?;
            let temp = tempfile::NamedTempFile::new_in(parent)?;
            fs::write(temp.path(), data)?;
            temp.persist(dest).map_err(|e| e.error)?;
        }
    }
    Ok(())
}

/// Each rename either exchanges two existing entries or requires a vacant destination.
/// A check followed by std::fs::rename could overwrite an empty directory.
enum Move {
    Publish,
    Exchange,
}

impl Move {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn apply(self, base: &Path, candidate: &Path) -> Result<()> {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let a = CString::new(base.as_os_str().as_bytes())?;
        let b = CString::new(candidate.as_os_str().as_bytes())?;
        // SAFETY: both NUL-terminated buffers remain alive for the syscall.
        #[cfg(target_os = "linux")]
        let status = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                match self {
                    Self::Publish => libc::RENAME_NOREPLACE,
                    Self::Exchange => libc::RENAME_EXCHANGE,
                },
            )
        };
        #[cfg(target_os = "macos")]
        let status = unsafe {
            libc::renamex_np(
                a.as_ptr(),
                b.as_ptr(),
                match self {
                    Self::Publish => libc::RENAME_EXCL,
                    Self::Exchange => libc::RENAME_SWAP,
                },
            )
        };
        if status != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn apply(self, _: &Path, _: &Path) -> Result<()> {
        anyhow::bail!("atomic checkout rename unavailable")
    }
}

impl Repository {
    pub fn new(root: &Path, name: &str) -> Result<Self> {
        ensure!(
            shorthand(name),
            "use a local fixture name in owner/repo form"
        );
        let slug = folder(&name.to_ascii_lowercase())?;
        let workspace = directory(root, "workspace")?;
        Ok(Self {
            name: name.to_ascii_lowercase(),
            source: inside(&directory(root, "sources")?, &slug)?,
            mirror: inside(&directory(root, "mirrors")?, &slug)?,
            base: inside(&directory(&workspace, "repos")?, &slug)?,
            metadata: directory(&directory(root, "metadata")?, &slug)?,
            workspace,
        })
    }

    pub(super) fn configuration(&self, repo: &Path) -> Result<(PathBuf, String)> {
        self.configuration_for(repo, repo)
    }

    fn configuration_for(&self, repo: &Path, target: &Path) -> Result<(PathBuf, String)> {
        let (git_dir, label) = if target == self.mirror {
            (repo.to_owned(), "mirror")
        } else {
            (
                repo.join(".git"),
                if target == self.source {
                    "source"
                } else {
                    "base"
                },
            )
        };
        ensure!(git_dir.symlink_metadata()?.is_dir(), "invalid Git metadata");
        let config = inside(&git_dir, "config")?;
        ensure!(
            config.symlink_metadata()?.len() <= 64 * 1024,
            "oversize configuration"
        );
        let fingerprint = digest(&fs::read_to_string(config)?);
        let seal = inside(&self.metadata, label)?;
        for forbidden in [
            "objects/info/alternates",
            "hooks",
            "commondir",
            "config.worktree",
        ] {
            ensure!(
                !inside(&git_dir, forbidden)?.try_exists()?,
                "unexpected Git metadata"
            );
        }
        Ok((seal, fingerprint))
    }

    fn check_config(&self, repo: &Path, record: bool) -> Result<()> {
        let (seal, fingerprint) = self.configuration(repo)?;
        if record {
            save(&seal, &fingerprint)?;
        } else {
            ensure!(
                read::<String>(&seal)?.as_ref() == Some(&fingerprint),
                "unmanaged or changed repository configuration"
            );
        }
        Ok(())
    }

    /// Accept an existing fixture clone only if Git would write precisely
    /// that configuration for a fresh clone of this local mirror.
    pub async fn adopt(&self) -> Result<Value> {
        self.check_config(&self.source, false)?;
        self.check_config(&self.mirror, false)?;
        let (seal, candidate) = self.configuration(&self.base)?;
        let marker = inside(&self.metadata, "adopted")?;
        if seal.try_exists()? {
            self.check_config(&self.base, false)?;
            ensure!(read::<bool>(&marker)? == Some(true), "already managed");
        } else {
            let probe = tempfile::tempdir_in(&self.metadata)?;
            git(
                probe.path(),
                &[
                    "clone",
                    "--no-local",
                    "--template=",
                    text(&self.mirror)?,
                    ".",
                ],
            )
            .await?;
            ensure!(
                self.configuration(probe.path())?.1 == candidate,
                "unexpected clone configuration"
            );
            revision(&git(&self.base, &["rev-parse", "HEAD"]).await?)?;
            save(&marker, &true)?;
            save(&seal, &candidate)?;
        }
        Ok(json!({"full_name": self.name, "adopted": true}))
    }

    pub fn verify(&self) -> Result<()> {
        self.check_config(&self.source, false)?;
        self.check_config(&self.mirror, false)?;
        self.check_config(&self.base, false)
    }

    pub(super) fn verify_base(&self) -> Result<()> {
        self.check_config(&self.base, false)
    }

    pub(super) fn verify_source(&self) -> Result<()> {
        self.check_config(&self.source, false)
    }

    /// The managed base follows only the sealed fixture's main branch.
    /// Recheck seals before deciding whether a fetch failure is recoverable.
    pub(super) async fn catch_up(&self) -> Result<CatchUp> {
        if !self.base.try_exists()? {
            self.sync()
                .await
                .context("could not initialize local checkout")?;
            return Ok(CatchUp::Current);
        }
        if !self.on_main().await? {
            return Ok(CatchUp::Current);
        }
        if !self.source.try_exists()? {
            return Ok(CatchUp::Retry);
        }
        self.check_config(&self.source, false)?;
        if self.mirror.try_exists()? {
            self.check_config(&self.mirror, false)?;
        }
        match self.update_mirror().await {
            Ok(_) => {}
            Err(error) if error.is::<mirror::Attention>() => {
                return Ok(CatchUp::Kept("its local mirror needs attention"));
            }
            Err(_) => return Ok(CatchUp::Retry),
        }
        match self.fill_base().await {
            Ok(_) => {}
            Err(error) if error.is::<mirror::Attention>() => {
                return Ok(CatchUp::Kept("its local mirror needs attention"));
            }
            Err(_) => return Ok(CatchUp::Retry),
        }
        self.fast_forward("refs/remotes/origin/main").await
    }

    async fn fast_forward(&self, upstream: &str) -> Result<CatchUp> {
        if self.ancestor(upstream, "HEAD").await? {
            return Ok(CatchUp::Current);
        }
        if !self.ancestor("HEAD", upstream).await? {
            return Ok(CatchUp::Kept("local and source commits have diverged"));
        }
        let metadata = self.base.join(".git");
        if other_operation(&metadata)? || inside(&metadata, "MERGE_HEAD")?.try_exists()? {
            return Ok(CatchUp::Kept("a Git operation is in progress"));
        }
        if !git(
            &self.base,
            &["status", "--porcelain", "--untracked-files=no", "-z"],
        )
        .await?
        .is_empty()
        {
            return Ok(CatchUp::Kept("it has uncommitted changes"));
        }
        // Let Git check untracked and ignored paths for collisions. Unrelated
        // local files do not prevent a safe update.
        let (status, _) = git_status(
            &self.base,
            &["merge", "--ff-only", "--no-overwrite-ignore", upstream],
        )
        .await?;
        Ok(if status.success() {
            CatchUp::Current
        } else {
            CatchUp::Kept("the fast-forward failed")
        })
    }

    pub async fn seed(&self, input: &Value) -> Result<Value> {
        if self.source.exists() {
            self.check_config(&self.source, false)?;
        } else {
            fs::create_dir(&self.source)?;
            git(
                &self.source,
                &["init", "--initial-branch=main", "--template="],
            )
            .await?;
            self.check_config(&self.source, true)?;
        }
        if !input["files"].is_null() {
            put_files(&self.source, &input["files"])?;
        }
        git(&self.source, &["add", "-A", "--", "."]).await?;
        git(
            &self.source,
            &["commit", "--allow-empty", "-m", "Synthetic source revision"],
        )
        .await?;
        let head = git(&self.source, &["rev-parse", "HEAD"]).await?;
        Ok(json!({"repo":self.name,"revision":head,"default_branch":"main"}))
    }

    async fn fill(&self, target: &Path, from: &Path, bare: bool) -> Result<()> {
        if bare && target.exists() {
            self.fetch_mirror().await?;
        } else if target.exists() {
            self.check_config(target, false)?;
            let mapping = "+refs/heads/*:refs/remotes/origin/*";
            git(target, &["fetch", "--no-tags", text(from)?, mapping]).await?;
        } else {
            let stage = clone_stage(target, from, bare).await?;
            self.install(stage, target)?;
            if bare {
                self.stamp_mirror()?;
            }
        }
        Ok(())
    }

    /// Publish a finished clone. A folder that appeared in the meantime is
    /// never replaced, and a clone that cannot be sealed is withdrawn so the
    /// next attempt does not find an unmanaged repository.
    fn install(&self, stage: tempfile::TempDir, target: &Path) -> Result<()> {
        let (seal, expected) = self.configuration_for(stage.path(), target)?;
        let original = stage.path().symlink_metadata()?;
        Move::Publish.apply(stage.path(), target)?;
        // Nothing should retain cleanup rights to either name after publication.
        let _ = stage.keep();
        let current = target.symlink_metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                original.dev() == current.dev() && original.ino() == current.ino(),
                "clone was replaced before sealing"
            );
        }
        ensure!(
            self.configuration(target)?.1 == expected,
            "configuration changed before sealing"
        );
        let Err(error) = save(&seal, &expected) else {
            return Ok(());
        };
        let links = if target == self.mirror {
            target.join("worktrees")
        } else {
            target.join(".git/worktrees")
        };
        // Someone may already have started work from the visible clone.
        if !links.try_exists()? {
            let name = format!("unsealed-{}", uuid::Uuid::new_v4().simple());
            Move::Publish
                .apply(target, &self.metadata.join(&name))
                .context("could not withdraw an unsealed clone")?;
            return Err(error).with_context(|| format!("unsealed clone retained as {name}"));
        }
        Err(error)
    }

    pub async fn sync(&self) -> Result<Value> {
        self.check_config(&self.source, false)?;
        let preserved = self.update_mirror().await?;
        let retried = self.fill_base().await?;
        let preserved = preserved.or(retried);
        let status = git(&self.base, &["status", "--porcelain", "--ignored", "-z"]).await?;
        let (_, branch) = git_status(&self.base, &["symbolic-ref", "-q", "HEAD"]).await?;
        let revision = git(&self.base, &["rev-parse", "refs/remotes/origin/main"]).await?;
        let adopted = read::<bool>(&inside(&self.metadata, "adopted")?)?.unwrap_or(false);
        let mut state = "kept";
        if status.is_empty()
            && branch == "refs/heads/main"
            && !inside(&self.base.join(".git"), "MERGE_HEAD")?.try_exists()?
            && !other_operation(&self.base.join(".git"))?
            && self.ancestor("HEAD", &revision).await?
        {
            git(
                &self.base,
                &["merge", "--ff-only", "--no-overwrite-ignore", &revision],
            )
            .await?;
            state = "ready";
        }
        let head = git(&self.base, &["rev-parse", "HEAD"]).await?;
        let mut result = json!({"full_name":self.name,"default_branch":"main",
            "revision":revision,"head":head,"state":state,"dirty":!status.is_empty(),
            "adopted":adopted});
        if let Some(name) = preserved {
            result["preserved_mirror"] = json!(name);
        }
        Ok(result)
    }

    pub async fn resolve(&self, reference: &str) -> Result<Option<String>> {
        let (status, sha) =
            git_status(&self.base, &["rev-parse", "--verify", "--quiet", reference]).await?;
        ensure!(
            matches!(status.code(), Some(0 | 1)),
            "could not inspect Git reference"
        );
        Ok(status.success().then_some(sha))
    }

    pub async fn ancestor(&self, a: &str, b: &str) -> Result<bool> {
        let (status, _) = git_status(&self.base, &["merge-base", "--is-ancestor", a, b]).await?;
        ensure!(
            matches!(status.code(), Some(0 | 1)),
            "could not verify ancestry"
        );
        Ok(status.success())
    }
}

/// Clone beside the target. A failed clone disappears with its directory.
async fn clone_stage(target: &Path, from: &Path, bare: bool) -> Result<tempfile::TempDir> {
    let stage = tempfile::tempdir_in(target.parent().context("missing clone parent")?)?;
    let mut args = vec!["clone", "--no-local", "--template="];
    if bare {
        args.push("--bare");
    }
    args.extend([text(from)?, "."]);
    git(stage.path(), &args).await?;
    Ok(stage)
}

pub(super) enum CatchUp {
    Current,
    Kept(&'static str),
    Retry,
}

pub(super) fn other_operation(git_dir: &Path) -> Result<bool> {
    for name in [
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "BISECT_START",
        "MERGE_AUTOSTASH",
        "index.lock",
    ] {
        if inside(git_dir, name)?.try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Jobs {
    pub(super) async fn checkout(&self, name: &str, commit: &str, dest: &Path) -> Result<()> {
        let repo = Repository::new(&self.root, name)?;
        let _guard = repo.hold(&self.root).await?;
        repo.check_config(&repo.source, false)?;
        revision(commit)?;
        git(dest, &["init", "--template="]).await?;
        git(
            dest,
            &[
                "fetch",
                "--depth=1",
                "--no-tags",
                text(&repo.source)?,
                commit,
            ],
        )
        .await?;
        git(dest, &["checkout", "--detach", "FETCH_HEAD"]).await?;
        ensure!(
            git(dest, &["rev-parse", "HEAD"])
                .await?
                .eq_ignore_ascii_case(commit),
            "checkout mismatch"
        );
        fs::remove_file(dest.join(".git/FETCH_HEAD"))?;
        Ok(())
    }
}
