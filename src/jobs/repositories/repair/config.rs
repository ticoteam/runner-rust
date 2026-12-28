//! Put a drifted managed base configuration back to its sealed text.
//! The seal only holds a digest, so a fresh clone of the sealed mirror has to
//! reproduce the text. Git never runs in the base before that text is back.
use super::super::{Repository, digest, git, inside, read, text};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, Permissions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const LIMIT: u64 = 64 * 1024;
const OLD_LOCK: Duration = Duration::from_secs(30 * 60);
const BACKUP: &str = "tico-config-backup-";
const VERSION: &str = "core.repositoryformatversion";

type Settings = BTreeMap<String, Vec<String>>;

/// Read a bounded regular file with no other name.
fn snapshot(path: &Path) -> Result<(Vec<u8>, Permissions)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "configuration is not a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "configuration has another link");
    }
    let mut bytes = Vec::new();
    (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(
        u64::try_from(bytes.len())? <= LIMIT,
        "oversize configuration"
    );
    Ok((bytes, meta.permissions()))
}

/// Parse a private copy outside any repository, without following includes.
async fn settings(scratch: &Path, bytes: &[u8]) -> Result<Settings> {
    let copy = tempfile::NamedTempFile::new_in(scratch)?;
    fs::write(copy.path(), bytes)?;
    let listed = git(
        scratch,
        &[
            "config",
            "--file",
            text(copy.path())?,
            "--no-includes",
            "--null",
            "--list",
        ],
    )
    .await
    .context("repository format cannot be read safely; configuration left intact")?;
    let mut found = Settings::new();
    for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        found
            .entry(key.to_owned())
            .or_default()
            .push(value.to_owned());
    }
    Ok(found)
}

/// The settings that decide how Git reads the rest of the repository.
fn layout(settings: &Settings) -> Result<Settings> {
    ensure!(
        !settings
            .keys()
            .any(|key| key.starts_with("include.") || key.starts_with("includeif.")),
        "configuration includes another file; left intact"
    );
    let version = settings.get(VERSION).and_then(|values| values.last());
    ensure!(
        matches!(version.map(String::as_str), Some("0" | "1")),
        "repository format cannot be read safely; configuration left intact"
    );
    Ok(settings
        .iter()
        .filter(|(key, _)| *key == VERSION || key.starts_with("extensions."))
        .map(|(key, values)| (key.clone(), values.clone()))
        .collect())
}

/// Report any Git lock outside the object store. Age is only a hint for the
/// person reading the message. Nothing here removes someone else's lock.
pub(super) fn check_locks(git_dir: &Path) -> Result<()> {
    let objects = git_dir.join("objects");
    let mut pending = vec![git_dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if path != objects {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "lock") {
                let age = entry.metadata()?.modified()?.elapsed().unwrap_or_default();
                let name = path.strip_prefix(git_dir)?;
                if age >= OLD_LOCK {
                    bail!(
                        "Git lock {name:?} is {} minutes old. Check that no Git is running, then remove it by hand",
                        age.as_secs() / 60
                    );
                }
                bail!("Git lock {name:?} is present; retry when Git has finished");
            }
        }
    }
    Ok(())
}

/// Git's own `config.lock`. Other Git writers fail while this is held.
pub(super) struct ConfigLock {
    path: PathBuf,
    file: File,
    installed: bool,
}

impl ConfigLock {
    pub(super) fn acquire(git_dir: &Path) -> Result<Self> {
        let path = inside(git_dir, "config.lock")?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            if error.kind() == ErrorKind::AlreadyExists {
                anyhow!("Git lock \"config.lock\" is present; retry when Git has finished")
            } else {
                error.into()
            }
        })?;
        Ok(Self {
            path,
            file,
            installed: false,
        })
    }

    /// Follow the lock after its whole checkout was renamed.
    pub(super) fn moved(&mut self, git_dir: &Path) {
        self.path = git_dir.join("config.lock");
    }

    /// Whether the name still leads to the file created here.
    fn owned(&self) -> bool {
        let Ok(there) = self.path.symlink_metadata() else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.file
                .metadata()
                .is_ok_and(|here| here.dev() == there.dev() && here.ino() == there.ino())
        }
        #[cfg(not(unix))]
        there.is_file()
    }

    /// Replace the configuration in one rename if it still equals `old`.
    /// Returns the name of the copy kept beside it.
    fn install(mut self, old: &[u8], replacement: &[u8]) -> Result<String> {
        let git_dir = self.path.parent().context("missing Git directory")?;
        let git_dir = git_dir.to_owned();
        let config = inside(&git_dir, "config")?;
        let (current, permissions) = snapshot(&config)?;
        ensure!(
            current == old,
            "Git configuration changed during repair; left intact"
        );
        self.file.write_all(replacement)?;
        self.file.set_permissions(permissions.clone())?;
        self.file.sync_all()?;
        let mut backup = tempfile::Builder::new()
            .prefix(BACKUP)
            .tempfile_in(&git_dir)?;
        backup.write_all(&current)?;
        backup.as_file().set_permissions(permissions)?;
        backup.as_file().sync_all()?;
        let name = text(backup.path().strip_prefix(&git_dir)?)?.to_owned();
        ensure!(
            snapshot(&config)?.0 == old,
            "Git configuration changed during repair, left intact"
        );
        ensure!(self.owned(), "Git lock changed during repair");
        let (_, saved) = backup.keep().map_err(|error| error.error)?;
        if let Err(error) = fs::rename(&self.path, &config) {
            let _ = fs::remove_file(saved);
            return Err(error.into());
        }
        self.installed = true;
        #[cfg(unix)]
        File::open(&git_dir)?.sync_all()?;
        Ok(name)
    }
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        if !self.installed && self.owned() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Repository {
    /// Restore changed or missing managed settings. Anything the seal cannot
    /// account for, including another repository format, is refused in place.
    pub(super) async fn restore_config(&self) -> Result<Option<String>> {
        let (seal, fingerprint) = self
            .configuration(&self.base)
            .context("the base configuration or its Git metadata is unsafe; left intact")?;
        let sealed = read::<String>(&seal)?.context("unmanaged repository configuration")?;
        if sealed == fingerprint {
            return Ok(None);
        }
        let git_dir = self.base.join(".git");
        check_locks(&git_dir)?;
        let (current, _) = snapshot(&inside(&git_dir, "config")?)?;
        let scratch = tempfile::tempdir_in(&self.metadata)?;
        let found = settings(scratch.path(), &current).await?;
        let format = layout(&found)?;

        self.check_config(&self.mirror, false)?;
        let probe = scratch.path().join("clone");
        fs::create_dir(&probe)?;
        git(
            &probe,
            &[
                "clone",
                "--no-local",
                "--template=",
                text(&self.mirror)?,
                ".",
            ],
        )
        .await?;
        let (expected, _) = snapshot(&probe.join(".git/config"))?;
        ensure!(
            digest(std::str::from_utf8(&expected)?) == sealed,
            "the sealed configuration cannot be reproduced; left intact"
        );
        let wanted = settings(scratch.path(), &expected).await?;
        ensure!(
            format == layout(&wanted)?,
            "repository format or extensions differ from the seal; configuration left intact"
        );
        // Do not name the setting. A key can contain an address.
        ensure!(
            found.iter().all(|(key, values)| wanted
                .get(key)
                .is_some_and(|known| values.len() <= known.len())),
            "configuration has settings outside the seal; left intact"
        );
        let origin = "remote.origin.url";
        let adopted = read::<bool>(&inside(&self.metadata, "adopted")?)?.unwrap_or(false);
        ensure!(
            !adopted || found.get(origin) == wanted.get(origin),
            "the adopted origin cannot be verified; configuration left intact"
        );

        check_locks(&git_dir)?;
        let saved = ConfigLock::acquire(&git_dir)?.install(&current, &expected)?;
        self.verify_base()?;
        Ok(Some(saved))
    }
}

#[cfg(test)]
mod tests;
