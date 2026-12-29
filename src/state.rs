use crate::hub::{Hub, segment};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    num::NonZeroU32,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub mod flight;

pub fn temporary(dir: &Path) -> Result<PathBuf> {
    let root = dir.canonicalize()?;
    let temp = std::env::temp_dir().canonicalize()?;
    ensure!(
        root.is_dir() && root != temp && root.starts_with(temp),
        "use a private temporary directory"
    );
    Ok(root)
}

pub fn write(path: &Path, data: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("missing state parent")?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        !path.is_symlink() && path.is_file(),
        "expected regular test data"
    );
    Ok(serde_json::from_reader(File::open(path)?)?)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub synthetic: bool,
    pub url: String,
    #[serde(default = "capacity")]
    pub capacity: usize,
    #[serde(default = "crate::delivery::default_upload_retry_ms")]
    pub upload_retry_ms: NonZeroU32,
    #[serde(default)]
    pub screen: bool,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub integrations: Value,
    #[serde(skip)]
    pub path: PathBuf,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub share_operator: bool,
    #[serde(default)]
    pub runtimes: BTreeMap<String, bool>,
}

fn capacity() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}
impl Config {
    pub fn open(path: &Path) -> Result<Self> {
        let dir = temporary(
            path.parent()
                .context("expected a configuration in a temporary directory")?,
        )?;
        let mut config = crate::profiles::decode(read(path)?)?;
        ensure!(
            config.synthetic && config.capacity > 0,
            "expected a synthetic runner configuration"
        );
        Hub::new(&config.url)?;
        config.path = dir.join(path.file_name().context("missing configuration name")?);
        Ok(config)
    }
    pub fn save(&self) -> Result<()> {
        crate::profiles::save(self)
    }
    pub fn root(&self) -> &Path {
        self.path.parent().expect("validated configuration")
    }
    pub fn add(&mut self, name: &str, share_operator: bool) -> Result<()> {
        crate::profiles::add(self, name, share_operator)
    }
    pub fn login(&mut self, name: &str, runtime: &str) -> Result<()> {
        crate::profiles::login(self, name, runtime)
    }
    pub fn store(&self) -> Result<Store> {
        let root = self.root().join("runner-state");
        ensure!(!root.is_symlink());
        fs::create_dir_all(&root)?;
        for part in ["pending", "threads", "done", "work"] {
            let dir = root.join(part);
            ensure!(!dir.is_symlink());
            fs::create_dir_all(dir)?;
        }
        Ok(Store(root))
    }
}

/// A concurrent child spawn can inherit the same file description until
/// exec, even with CLOEXEC. End the lock when its owner leaves scope.
#[derive(Debug)]
pub struct FileLock(File);

impl FileLock {
    pub(crate) fn acquire(file: File) -> Result<Self> {
        file.try_lock()?;
        Ok(Self(file))
    }

    #[cfg(test)]
    pub(crate) fn duplicate(&self) -> Result<File> {
        Ok(self.0.try_clone()?)
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Clone)]
pub struct Store(pub PathBuf);
impl Store {
    pub fn acquire(&self) -> Result<FileLock> {
        let path = self.0.join("running");
        ensure!(!path.is_symlink());
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        FileLock::acquire(file).context("another runner owns this state")
    }
    pub fn pending(&self, id: &str) -> Result<PathBuf> {
        Ok(self
            .0
            .join("pending")
            .join(format!("{}.json", segment(id)?)))
    }
    pub fn done(&self, id: &str) -> Result<PathBuf> {
        Ok(self.0.join("done").join(format!("{}.json", segment(id)?)))
    }
    pub fn finish(&self, id: &str) -> Result<()> {
        let path = self.pending(id)?;
        fs::rename(&path, self.done(id)?)?;
        #[cfg(unix)]
        for part in ["pending", "done"] {
            File::open(self.0.join(part))?.sync_all()?;
        }
        Ok(())
    }
    pub fn flight(&self, kind: &str, row: Value) -> Result<()> {
        flight::emit(self, kind, row);
        Ok(())
    }
}
pub fn session(attempt: &Value, config: &Value) -> String {
    // A retained Pi can change its thinking level in place. Keep the
    // original key format for all other providers.
    let effort = if config["runtime"] == "pi" {
        &Value::Null
    } else {
        &config["reasoning_effort"]
    };
    session_with_effort(attempt, config, effort)
}

pub(crate) fn session_with_effort(attempt: &Value, config: &Value, effort: &Value) -> String {
    let scope = json!([
        attempt["bot"],
        attempt["lane"],
        attempt["conversation"]["id"],
        attempt["task"]["id"],
        attempt["bot_session_epoch"],
        attempt["session_epoch"],
        attempt["session_fence"],
        config["runtime"],
        config["model"],
        config["profile"],
        config["source"],
        config["subscription"],
        attempt["subscriptions"],
        effort,
        config["synthetic_case"],
        attempt["principal"]
    ]);
    format!("{:x}", Sha256::digest(scope.to_string()))
}

#[cfg(test)]
mod ownership {
    use super::*;

    #[test]
    fn a_duplicate_descriptor_does_not_extend_supervision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store(dir.path().to_owned());
        let owner = store.acquire()?;
        let inherited = owner.duplicate()?;
        assert!(store.acquire().is_err());
        drop(owner);
        let successor = store.acquire()?;
        drop(inherited);
        assert!(store.acquire().is_err());
        drop(successor);
        store.acquire()?;
        Ok(())
    }
}
