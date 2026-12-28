//! Keep the directory open so a new folder cannot inherit a parked process
//! through inode reuse. No launch path is selected by the child.
use super::Launch;
use anyhow::Result;
#[cfg(unix)]
use std::{
    fs::File,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[cfg(unix)]
struct Directory(PathBuf, File);

#[cfg(unix)]
impl Directory {
    fn open(path: &Path) -> Result<Self> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        let dir = Self(path.to_owned(), file);
        anyhow::ensure!(dir.current(path), "launch directory changed");
        Ok(dir)
    }

    fn current(&self, path: &Path) -> bool {
        let Ok(held) = self.1.metadata() else {
            return false;
        };
        path == self.0
            && path.canonicalize().is_ok_and(|p| p == path)
            && path
                .symlink_metadata()
                .is_ok_and(|now| now.is_dir() && (held.dev(), held.ino()) == (now.dev(), now.ino()))
    }
}

#[cfg(unix)]
pub(crate) struct Directories {
    folder: Directory,
    home: Option<Directory>,
}

#[cfg(unix)]
impl Directories {
    pub(crate) fn open(next: &Launch) -> Result<Self> {
        Ok(Self {
            folder: Directory::open(&next.folder)?,
            home: (next.folder != next.home)
                .then(|| Directory::open(&next.home))
                .transpose()?,
        })
    }

    pub(crate) fn current(&self, next: &Launch) -> bool {
        self.folder.current(&next.folder)
            && match &self.home {
                Some(home) => home.current(&next.home),
                None => next.home == next.folder,
            }
    }
}

#[cfg(not(unix))]
pub(crate) struct Directories;

#[cfg(not(unix))]
impl Directories {
    pub(crate) fn open(_: &Launch) -> Result<Self> {
        Ok(Self)
    }
    pub(crate) fn current(&self, _: &Launch) -> bool {
        false
    }
}

#[cfg(all(test, unix))]
#[test]
fn changing_either_directory_invalidates_the_pair() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let next = Launch {
        folder: root.join("folder"),
        home: root.join("home"),
        gateway: false,
        private_workspace: false,
    };
    std::fs::create_dir(&next.folder)?;
    std::fs::create_dir(&next.home)?;
    for replaced in [&next.folder, &next.home] {
        let pins = Directories::open(&next)?;
        assert!(pins.current(&next));
        std::fs::remove_dir(replaced)?;
        assert!(!pins.current(&next));
        std::fs::create_dir(replaced)?;
        assert!(!pins.current(&next));
    }
    let link = root.join("alias");
    std::os::unix::fs::symlink(&next.home, &link)?;
    assert!(Directory::open(&link).is_err());
    Ok(())
}
