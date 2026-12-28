//! One private snapshot per synthetic configuration. Admission and updates
//! serialize on a stable file, independent of the snapshot's atomic rename.
use super::{Config, Login, LoginState, Registry};
use crate::state;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) struct Store {
    dir: PathBuf,
    layout: [u8; 32],
    epoch: Uuid,
    config: Config,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    layout: [u8; 32],
    epoch: Uuid,
    rows: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    login: Login,
    source: Option<String>,
    configured_active: Option<bool>,
    state: LoginState,
}

fn layout(config: &Config) -> [u8; 32] {
    let fields = json!([
        config.profiles,
        config.default_profile,
        config.integrations["accounts"]
    ]);
    Sha256::digest(fields.to_string()).into()
}

fn lock(dir: &Path) -> Result<File> {
    let path = dir.join("lock");
    ensure!(
        !dir.is_symlink() && !path.is_symlink(),
        "invalid account lock"
    );
    let file = File::options()
        .create(true)
        .append(true)
        .read(true)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

impl Store {
    pub(super) fn open(config: &Config, reg: &mut Registry) -> Result<Self> {
        let parent = config.path.parent().context("missing test configuration")?;
        state::temporary(parent)?;
        let mut hash = Sha256::new();
        hash.update(
            config
                .path
                .file_name()
                .context("missing config name")?
                .as_encoded_bytes(),
        );
        hash.update([0]);
        hash.update(config.url.as_bytes());
        let dir = config
            .store()?
            .0
            .join(format!("accounts-{:x}", hash.finalize()));
        ensure!(!dir.is_symlink(), "invalid account state directory");
        fs::create_dir_all(&dir)?;
        let _lock = lock(&dir)?;
        let mut store = Self {
            dir,
            layout: layout(config),
            epoch: Uuid::new_v4(),
            config: config.clone(),
        };
        let disk = crate::profiles::reload(config).config;
        ensure!(
            disk.url == config.url && layout(&disk) == store.layout,
            "account configuration changed"
        );
        let path = store.dir.join("snapshot.json");
        ensure!(!path.is_symlink(), "invalid account state");
        if path.try_exists()? {
            let snapshot = store.read()?;
            if snapshot.layout == store.layout {
                store.epoch = snapshot.epoch;
                store.restore(reg, snapshot)?;
                return Ok(store);
            }
            // Retain unrelated logins across a profile edit. A changed
            // binding, sign-out or newer configured revision starts clean.
            for row in snapshot.rows {
                if let Some(entry) = reg.entries.get_mut(&row.login)
                    && row.source.as_deref() == entry.source
                    && row.configured_active == entry.configured_active
                    && row.state.revision >= entry.state.revision
                {
                    entry.state = row.state;
                }
            }
        }
        store.occupancy(reg)?;
        store.save(reg)?;
        Ok(store)
    }

    fn read(&self) -> Result<Snapshot> {
        let snapshot: Snapshot = state::read(&self.dir.join("snapshot.json"))
            .map_err(|_| anyhow::anyhow!("unreadable account state"))?;
        ensure!(snapshot.version == 1, "unsupported account state");
        for row in &snapshot.rows {
            let subscription = row.login.binding.strip_prefix("subscription:");
            for (field, saved) in &row.state.windows {
                ensure!(
                    super::subscriptions::valid_window(field, saved, subscription),
                    "invalid account window"
                );
            }
            for (field, reading) in &row.state.projections {
                ensure!(
                    subscription.is_none()
                        && super::label(&reading.subscription)
                        && super::subscriptions::valid_window(
                            field,
                            &reading.window,
                            Some(&reading.subscription)
                        ),
                    "invalid subscription report"
                );
            }
        }
        Ok(snapshot)
    }

    fn restore(&self, reg: &mut Registry, snapshot: Snapshot) -> Result<()> {
        ensure!(
            snapshot.epoch == self.epoch && snapshot.layout == self.layout,
            "account configuration changed"
        );
        let mut rows: BTreeMap<_, _> = snapshot
            .rows
            .into_iter()
            .map(|row| (row.login, row.state))
            .collect();
        ensure!(rows.len() == reg.entries.len(), "invalid account state");
        for (key, entry) in &mut reg.entries {
            let state = rows.remove(key).context("missing account state")?;
            if entry.state.id != state.id || entry.state.generation != state.generation {
                entry.models = None;
                entry.account = None;
                entry.pending = None;
            } else if entry.state.revision != state.revision || !state.active {
                entry.pending = None;
            }
            entry.state = state;
        }
        self.occupancy(reg)
    }

    pub(super) fn load(&self, reg: &mut Registry) -> Result<File> {
        let guard = lock(&self.dir)?;
        self.restore(reg, self.read()?)?;
        Ok(guard)
    }

    /// A saved sign-in reaches the registration before the supervisor reopens
    /// the accounts. An answer read before it must not be used in between.
    pub(super) fn registered(&self) -> Result<()> {
        let disk = crate::profiles::reload(&self.config).config;
        ensure!(
            layout(&disk) == self.layout,
            "account configuration changed"
        );
        Ok(())
    }

    pub(super) fn save(&self, reg: &Registry) -> Result<()> {
        let rows = reg
            .entries
            .iter()
            .map(|(login, entry)| Row {
                login: login.clone(),
                source: entry.source.map(str::to_owned),
                configured_active: entry.configured_active,
                state: entry.state.clone(),
            })
            .collect();
        let snapshot = Snapshot {
            version: 1,
            layout: self.layout,
            epoch: self.epoch,
            rows,
        };
        state::write(&self.dir.join("snapshot.json"), &snapshot)
    }

    // A live subscription owns one locked marker. The kernel closes it on
    // exit, including an ungraceful exit. Only unlocked markers are swept.
    fn occupancy(&self, reg: &mut Registry) -> Result<()> {
        let mut counts = BTreeMap::new();
        for item in fs::read_dir(&self.dir)? {
            let item = item?;
            let name = item.file_name();
            let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".lease")) else {
                continue;
            };
            let (owner, nonce) = stem.split_once('.').context("invalid reservation")?;
            let owner = Uuid::parse_str(owner)?;
            Uuid::parse_str(nonce)?;
            ensure!(item.file_type()?.is_file(), "invalid reservation file");
            let file = File::options().read(true).write(true).open(item.path())?;
            match file.try_lock() {
                Ok(()) => {
                    drop(file);
                    fs::remove_file(item.path())?;
                }
                Err(TryLockError::WouldBlock) => *counts.entry(owner).or_insert(0) += 1,
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        for entry in reg.entries.values_mut() {
            entry.busy = counts.get(&entry.state.id).copied().unwrap_or_default();
        }
        Ok(())
    }

    pub(super) fn reserve(&self, owner: Uuid) -> Result<Reservation> {
        let path = self.dir.join(format!("{owner}.{}.lease", Uuid::new_v4()));
        let file = File::create_new(&path)?;
        file.try_lock()?;
        Ok(Reservation {
            path,
            file: Some(file),
        })
    }
}

pub(super) struct Reservation {
    path: PathBuf,
    file: Option<File>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(dir) = self.path.parent()
            && let Ok(_lock) = lock(dir)
        {
            drop(self.file.take());
            let _ = fs::remove_file(&self.path);
        }
    }
}
