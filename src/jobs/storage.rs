use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(super) fn key(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && name.len() <= 120
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)),
        "invalid identifier"
    );
    Ok(name)
}

/// Resolve children of a private, canonical temporary directory. Never let
/// an entry, even one that is currently dangling, redirect a later operation.
pub(super) fn inside(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(
        !relative.is_empty()
            && relative.len() <= 1000
            && !relative.chars().any(char::is_control)
            && !relative.contains('\\'),
        "invalid relative path"
    );
    let mut target = root.to_owned();
    for part in Path::new(relative).components() {
        ensure!(
            matches!(part, Component::Normal(_)),
            "path escapes workspace"
        );
        ensure!(
            !part
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(".git"),
            "reserved Git path"
        );
        target.push(part);
        match target.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.is_file() || meta.is_dir(),
                "symlinks and special files are refused"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(target != root, "empty path");
    Ok(target)
}

pub(super) fn directory(root: &Path, relative: &str) -> Result<PathBuf> {
    let dir = inside(root, relative)?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub(super) struct ResourceLock(File);

impl Drop for ResourceLock {
    fn drop(&mut self) {
        // Another task may be between fork and exec, still holding a copy
        // of the descriptor. Release explicitly at the end of this scope.
        let _ = self.0.unlock();
    }
}

pub(super) fn lock(root: &Path, resource: &str) -> Result<ResourceLock> {
    let dir = directory(root, "locks")?;
    let name = format!("{}.lock", super::digest(resource));
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(inside(&dir, &name)?)?;
    file.try_lock()
        .map_err(|_| anyhow::anyhow!("resource busy"))?;
    Ok(ResourceLock(file))
}

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 20_000_000,
        "invalid local record"
    );
    Ok(Some(serde_json::from_reader(File::open(path)?)?))
}

pub(super) fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().expect("state directory");
    let mut tmp = NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub(super) fn remove(path: &Path) -> Result<()> {
    if path.try_exists()? {
        if path.symlink_metadata()?.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

const MAX_BYTES: u64 = 10_000_000;

pub(super) fn unpack(work: &Path, encoded: &str) -> Result<()> {
    if encoded.is_empty() {
        return Ok(());
    }
    ensure!(encoded.len() <= 13_333_336, "archive too large");
    let compressed = STANDARD.decode(encoded)?;
    ensure!(compressed.len() as u64 <= MAX_BYTES, "archive too large");
    let decoder = GzDecoder::new(compressed.as_slice()).take(2 * MAX_BYTES);
    let mut archive = tar::Archive::new(decoder);
    let mut remaining = MAX_BYTES;
    for (i, entry) in archive.entries()?.enumerate() {
        ensure!(i < 2048, "too many input files");
        let mut entry = entry?;
        let entry_path = entry.path()?;
        let name = entry_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("non-UTF8 path"))?;
        let name = name.strip_prefix("./").unwrap_or(name);
        let kind = entry.header().entry_type();
        if kind.is_dir() && matches!(name, "" | ".") {
            continue;
        }
        let path = inside(work, name)?;
        if kind.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        ensure!(
            kind.is_file() && entry.size() <= remaining,
            "invalid input file"
        );
        remaining -= entry.size();
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut file = NamedTempFile::new_in(parent)?;
        let size = std::io::copy(&mut entry, &mut file)?;
        ensure!(size == entry.size(), "truncated input");
        file.persist(path).map_err(|error| error.error)?;
    }
    let mut decoder = archive.into_inner();
    std::io::copy(&mut decoder, &mut std::io::sink())?;
    ensure!(decoder.limit() > 0, "expanded archive too large");
    Ok(())
}

pub(super) fn pack(out: &Path) -> Result<String> {
    if fs::read_dir(out)?.next().is_none() {
        return Ok(String::new());
    }
    let gzip = GzEncoder::new(Vec::new(), Compression::fast());
    let mut tar = tar::Builder::new(gzip);
    tar.follow_symlinks(false);
    tar.append_dir_all(".", out)?;
    let bytes = tar.into_inner()?.finish()?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "output exceeds limit");
    Ok(STANDARD.encode(bytes))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn an_inherited_descriptor_does_not_extend_ownership() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let guard = lock(dir.path(), "fixture")?;
        let inherited = guard.0.try_clone()?;
        assert!(lock(dir.path(), "fixture").is_err());
        drop(guard);
        let next = lock(dir.path(), "fixture")?;
        drop(inherited);
        assert!(lock(dir.path(), "fixture").is_err());
        drop(next);
        Ok(())
    }
}
