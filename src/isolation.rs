//! Working directories for the synthetic providers. All paths live under the
//! fixture store. The process still runs as the same OS user.
mod directories;
pub(crate) use directories::Directories;

use crate::{
    hub::segment,
    jobs::Checkout,
    state::{Store, temporary},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use tokio::process::Command;

fn root(store: &Store) -> Result<PathBuf> {
    ensure!(
        store.0.symlink_metadata()?.is_dir(),
        "invalid fixture store"
    );
    temporary(&store.0)
}

// All parents are already checked. Create one component at a time so an
// existing link is rejected before creating anything through it.
pub(crate) fn directory(parent: &Path, name: &str) -> Result<PathBuf> {
    ensure!(parent.canonicalize()? == parent, "invalid fixture parent");
    let path = parent.join(segment(name)?);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(err) = builder.create(&path)
        && err.kind() != ErrorKind::AlreadyExists
    {
        return Err(err.into());
    }
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "invalid fixture directory"
    );
    Ok(path)
}

const SCRATCH: &str = "turn-spaces";
const MARKER: &str = ".fixture-lease";

pub(crate) struct Lease {
    _lock: File,
    pub(crate) dir: TempDir,
}

impl Lease {
    pub(crate) fn scratch(store: &Store) -> Result<Self> {
        Self::new(&root(store)?)
    }

    fn new(root: &Path) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("turn-")
            .tempdir_in(directory(root, SCRATCH)?)?;
        let file = File::create_new(dir.path().join(MARKER))?;
        file.try_lock()?;
        Ok(Self { _lock: file, dir })
    }
}

/// The supervisor calls this before accepting claims. Only recover marked,
/// unlocked directories. Never sweep the session store or any checkout.
pub fn recover(store: &Store) -> Result<()> {
    let parent = root(store)?.join(SCRATCH);
    match parent.symlink_metadata() {
        Ok(meta) => ensure!(meta.is_dir(), "invalid turn scratch parent"),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry.file_name().as_encoded_bytes().starts_with(b"turn-")
        {
            continue;
        }
        let marker = entry.path().join(MARKER);
        match marker.symlink_metadata() {
            Ok(meta) if !meta.is_file() => continue,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
            _ => {}
        }
        let mut options = File::options();
        options.write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(marker)?;
        match file.try_lock() {
            Ok(()) => fs::remove_dir_all(entry.path())?,
            Err(fs::TryLockError::WouldBlock) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

enum Work {
    Session,
    Bot { path: PathBuf, binding: Value },
    Scratch(PathBuf),
    Personal(PathBuf),
}

/// One owner for the whole attempt, including fallback hops and cancellation.
pub struct AttemptSpace {
    root: PathBuf,
    work: Work,
    lease: Option<Lease>,
}

impl AttemptSpace {
    pub(crate) fn personal_copy(&self) -> Option<&Path> {
        match &self.work {
            Work::Personal(path) => Some(path),
            _ => None,
        }
    }

    pub fn open(store: &Store, attempt: &Value, bot_workspaces: bool) -> Result<Self> {
        let root = root(store)?;
        let page = attempt["make_page"]["task"].is_object();
        let relationship = attempt["lane"]
            .as_str()
            .is_some_and(|lane| lane.starts_with("entity:"));
        // A legacy nonempty personal claim must never use the shared checkout.
        let personal = match &attempt["personal"] {
            Value::Null | Value::Bool(false) => false,
            Value::Bool(true) => true,
            Value::String(text) => !text.is_empty(),
            Value::Object(fields) => !fields.is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Number(n) => n.as_f64() != Some(0.0),
        };
        let mut lease = None;
        let work = if page || relationship || personal {
            let id = segment(attempt["id"].as_str().context("missing attempt")?)?;
            let private = Lease::new(&root)?;
            let path = directory(private.dir.path(), "workspace")?;
            lease = Some(private);
            if page {
                fs::write(path.join(".tico-make-page-attempt"), id)?;
            }
            if page || relationship {
                Work::Scratch(path)
            } else {
                Work::Personal(path)
            }
        } else if bot_workspaces {
            let bot = segment(attempt["bot"].as_str().context("missing bot")?)?;
            let key = format!("{:x}", Sha256::digest(bot.as_bytes()));
            let path = directory(&directory(&root, "bot-spaces")?, &key)?;
            #[cfg(unix)]
            let binding = {
                use std::os::unix::fs::MetadataExt;
                let meta = path.symlink_metadata()?;
                json!(["bot-space", key, meta.dev(), meta.ino()])
            };
            #[cfg(not(unix))]
            let binding = json!(["bot-space", key]);
            Work::Bot { path, binding }
        } else {
            Work::Session
        };
        Ok(Self { root, work, lease })
    }

    pub fn binding(&self) -> Option<Value> {
        match &self.work {
            Work::Bot { binding, .. } => Some(binding.clone()),
            _ => None,
        }
    }

    pub fn scratch(&self) -> bool {
        matches!(self.work, Work::Scratch(_))
    }

    pub fn personal(&self) -> bool {
        matches!(self.work, Work::Personal(_))
    }

    pub fn disposable(&self) -> bool {
        self.scratch() || self.personal()
    }

    // The caller holds the selected checkout lock during the copy. A clone
    // excludes uncommitted and untracked files. Avoid hard-linked objects.
    pub(crate) async fn prepare_copy(&self, checkout: &Checkout) -> Result<()> {
        if let Work::Personal(folder) = &self.work {
            let to = folder.to_str().context("invalid personal copy path")?;
            checkout
                .publication_git(&["clone", "--no-local", "--template=", ".", to])
                .await?;
            checkout
                .publication_git(&["-C", to, "remote", "remove", "origin"])
                .await?;
        }
        Ok(())
    }

    pub fn paths(&mut self, key: &str, checkout: Option<&Path>, gateway: bool) -> Result<Launch> {
        let folder = match &self.work {
            Work::Scratch(dir) | Work::Personal(dir) => Some(dir.clone()),
            Work::Bot { path, .. } => Some(checkout.unwrap_or(path).to_owned()),
            Work::Session => checkout.map(Path::to_owned),
        };
        if let Some(path) = &folder {
            ensure!(
                path != &self.root && path.starts_with(&self.root) && path.canonicalize()? == *path,
                "unexpected fixture workspace"
            );
            ensure!(path.is_dir(), "invalid workspace");
        }
        let home = if gateway {
            if self.lease.is_none() {
                self.lease = Some(Lease::new(&self.root)?);
            }
            directory(self.lease.as_ref().unwrap().dir.path(), "gateway-home")?
        } else if self.disposable() {
            folder.clone().context("missing private workspace")?
        } else {
            directory(&directory(&self.root, "work")?, key)?
        };
        Ok(Launch {
            folder: folder.unwrap_or_else(|| home.clone()),
            home,
            gateway,
            private_workspace: self.disposable(),
        })
    }
}

pub struct Launch {
    pub folder: PathBuf,
    pub home: PathBuf,
    gateway: bool,
    private_workspace: bool,
}

impl Launch {
    /// Apply after env_clear and the synthetic relay grant. No parent
    /// environment is consulted and the strict Python fixture stays minimal.
    pub fn configure(&self, cmd: &mut Command) {
        cmd.current_dir(&self.folder)
            .env("HOME", &self.home)
            .env("TMPDIR", &self.home);
        if self.private_workspace {
            cmd.env("HUB_WORKSPACE", &self.folder)
                .env("TICO_PROJECTS_DIR", &self.folder);
        }
        if self.gateway {
            cmd.env("PYTHONNOUSERSITE", "1")
                .env("XDG_CONFIG_HOME", self.home.join(".config"))
                .env("XDG_CACHE_HOME", self.home.join(".cache"))
                .env("XDG_DATA_HOME", self.home.join(".local/share"))
                .env("XDG_STATE_HOME", self.home.join(".local/state"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{Checkouts, Jobs};

    #[tokio::test]
    async fn personal_copy_is_remote_free_and_starts_at_the_committed_tree() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store(tmp.path().canonicalize()?);
        let jobs = Jobs::new(&store.0)?;
        let row = json!({"id":"personal","bot":"demo","personal":true,
            "config":{"repo":"acme/demo"}});
        jobs.worktree(
            "seed",
            &json!({"repo":"acme/demo","files":{"note":"committed"}}),
        )
        .await?;
        let checkout = Checkouts::default().prepare(&store.0, &row).await?.unwrap();
        let base = &checkout.directory;
        fs::write(base.join("note"), "local change")?;
        fs::write(base.join("extra"), "untracked")?;
        let mut space = AttemptSpace::open(&store, &row, true)?;
        assert!(space.disposable() && space.personal() && !space.scratch());
        space.prepare_copy(&checkout).await?;
        let paths = space.paths("chat", Some(base), false)?;
        let copy = &paths.folder;
        assert!(copy != base && !copy.join("extra").exists());
        assert_eq!(fs::read_to_string(copy.join("note"))?, "committed");
        let remotes = checkout
            .publication_git(&["-C", copy.to_str().unwrap(), "remote"])
            .await?;
        assert!(remotes.is_empty());
        fs::write(copy.join("note"), "chat change")?;
        assert_eq!(fs::read_to_string(base.join("note"))?, "local change");
        drop(space);
        assert!(!copy.exists() && base.is_dir());
        Ok(())
    }
}
