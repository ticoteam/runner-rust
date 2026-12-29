//! Take a profile off the registration, then delete its folder if this runner
//! owns it.
use super::{folders, registration};
use crate::state::Config;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fs, path::PathBuf};

/// Pin the directory identity across the registration edit. Keep a replacement
/// even if it appears at the same path before cleanup.
pub(super) struct Folder {
    path: PathBuf,
    handle: fs::File,
}

impl Folder {
    fn open(path: PathBuf) -> Option<Self> {
        let handle = fs::File::open(&path).ok()?;
        Some(Self { path, handle })
    }

    #[cfg(unix)]
    fn remove(self) -> std::io::Result<bool> {
        use std::os::unix::fs::MetadataExt;
        let saved = self.handle.metadata()?;
        let same = |path: &std::path::Path| -> std::io::Result<bool> {
            let meta = path.symlink_metadata()?;
            Ok(meta.is_dir() && meta.dev() == saved.dev() && meta.ino() == saved.ino())
        };
        if self.path.canonicalize()? != self.path || !same(&self.path)? {
            return Ok(false);
        }
        let retired = self
            .path
            .with_file_name(format!(".unlisted-{}", uuid::Uuid::new_v4()));
        fs::rename(&self.path, &retired)?;
        // Only the directory we observed may be removed. A concurrent
        // replacement remains recoverable at its unique retired path.
        if retired.canonicalize()? != retired || !same(&retired)? {
            return Ok(false);
        }
        fs::remove_dir_all(retired)?;
        Ok(true)
    }
}

/// Edit the registration in memory. The caller saves it before discarding the
/// returned folder, so a crash can leave an unused folder but never a listed
/// profile without one.
pub(super) fn unlist(next: &mut Config, name: &str) -> Result<Option<Folder>> {
    ensure!(next.profiles.contains_key(name), "unknown profile");
    ensure!(
        next.default_profile.as_deref() != Some(name),
        "cannot remove default"
    );
    let folder = folders::made(next, name).and_then(Folder::open);
    registration::retire(next, name).context("invalid login revisions")?;
    next.profiles.remove(name);
    folders::forget(next, name);
    if let Some(assignments) = next
        .integrations
        .get_mut("accounts")
        .and_then(|accounts| accounts.get_mut("bot_profiles"))
        .and_then(Value::as_object_mut)
    {
        assignments.retain(|_, assigned| assigned.as_str() != Some(name));
    }
    Ok(folder)
}

/// A folder that cannot be deleted stays behind, already unlisted.
pub(super) fn discard(folder: Option<Folder>) -> bool {
    #[cfg(unix)]
    {
        folder.is_some_and(|dir| dir.remove().unwrap_or(false))
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        false
    }
}

/// Remove a profile that is not the default. Returns whether its folder was
/// deleted. A foreign or linked folder is only unlisted.
pub fn remove(config: &mut Config, name: &str) -> Result<bool> {
    let mut folder = None;
    registration::edit(config, |next| {
        folder = unlist(next, name)?;
        Ok(())
    })?;
    Ok(discard(folder))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn a_replacement_between_unlisting_and_cleanup_is_kept() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().canonicalize()?.join("profile");
        fs::create_dir(&path)?;
        let old = Folder::open(path.clone());
        assert!(old.is_some());
        fs::rename(&path, root.path().join("saved"))?;
        fs::create_dir(&path)?;
        fs::write(path.join("draft"), b"keep me")?;
        assert!(!discard(old));
        assert_eq!(fs::read(path.join("draft"))?, b"keep me");
        Ok(())
    }
}
