//! Look through a folder before it is deleted. Entries are never opened, so
//! a named pipe cannot hold this up, and links are never followed.
use crate::jobs::worktrees::generated;
use anyhow::Result;
use std::{
    fs::{self, Metadata},
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Place {
    /// A rebuildable folder.
    Cache,
    /// A linked checkout, with its own `.git` file at the top.
    Checkout,
    /// Git's folder for one linked checkout.
    Registration,
}

/// Sign-in files that no build writes. Certificates and `.pem` or `.key`
/// files are left out because installed packages carry them.
fn private(name: &str) -> bool {
    name == ".env"
        || name.strip_prefix(".env.").is_some_and(|kind| {
            !matches!(
                kind,
                "example" | "sample" | "template" | "dist" | "defaults"
            )
        })
        || matches!(
            name,
            ".netrc"
                | ".npmrc"
                | ".pgpass"
                | ".pypirc"
                | ".git-credentials"
                | "credentials"
                | "credentials.json"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
        )
        || [".p12", ".pfx", ".keystore"]
            .iter()
            .any(|end| name.ends_with(end))
}

#[cfg(unix)]
fn same_volume(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
}

#[cfg(not(unix))]
fn same_volume(_: &Metadata, _: &Metadata) -> bool {
    true
}

fn mark(path: &Path, meta: &Metadata) -> u64 {
    let mut hash = DefaultHasher::new();
    (path, meta.len(), meta.modified().ok()).hash(&mut hash);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // An edit that puts the old modification time back still shows here.
        (meta.ino(), meta.mode(), meta.ctime(), meta.ctime_nsec()).hash(&mut hash);
    }
    hash.finish()
}

/// A mark that changes with any edit below `root`, or None when it holds
/// something its deletion could lose: another repository, a sign-in file, a
/// special file or another volume.
pub(super) fn survey(root: &Path, place: Place) -> Result<Option<u64>> {
    let top = root.symlink_metadata()?;
    if !top.is_dir() || root.canonicalize()? != root {
        return Ok(None);
    }
    if let Some(parent) = root.parent()
        && !same_volume(&parent.symlink_metadata()?, &top)
    {
        return Ok(None);
    }
    let mut folders = vec![root.to_owned()];
    // Folder order can vary between two readings, so the marks are summed.
    let mut total = 0_u64;
    while let Some(dir) = folders.pop() {
        let mut bare = [false; 3];
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = entry.metadata()?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name == ".git" {
                if place == Place::Checkout && dir == root && meta.is_file() {
                    continue;
                }
                return Ok(None);
            }
            let relative = path.strip_prefix(root)?;
            let refused = match place {
                Place::Cache => !meta.is_dir() && private(&name),
                // Status shows every other private file in a checkout.
                Place::Checkout => {
                    !meta.is_dir() && private(&name) && generated(&relative.to_string_lossy())
                }
                Place::Registration => meta.is_symlink(),
            };
            if refused || !(meta.is_dir() || meta.is_file() || meta.is_symlink()) {
                return Ok(None);
            }
            match name.as_str() {
                "head" => bare[0] = !meta.is_dir(),
                "objects" => bare[1] = meta.is_dir(),
                "refs" => bare[2] = meta.is_dir(),
                _ => {}
            }
            total = total.wrapping_add(mark(relative, &meta));
            if meta.is_dir() {
                if !same_volume(&top, &meta) {
                    return Ok(None);
                }
                folders.push(path);
            }
        }
        // A bare repository has no `.git` entry to give it away.
        if bare == [true; 3] {
            return Ok(None);
        }
    }
    Ok(Some(total))
}

/// `python -m venv .` puts an environment among someone's own files. Only a
/// folder that holds nothing else is rebuildable as a whole.
pub(super) fn shared_environment(root: &Path) -> Result<bool> {
    if !root
        .join("pyvenv.cfg")
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
    {
        return Ok(false);
    }
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name().to_string_lossy().to_lowercase();
        if !matches!(
            name.as_str(),
            "pyvenv.cfg"
                | "bin"
                | "scripts"
                | "include"
                | "lib"
                | "lib64"
                | "share"
                | "etc"
                | "man"
                | "__pycache__"
                | ".gitignore"
                | ".lock"
                | "cachedir.tag"
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}
