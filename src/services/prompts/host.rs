//! Facts about the computer running this turn. They are observed locally and
//! replace any value in the claim. Bot instructions never mention them, so a
//! bot can move between machines without stale advice.
use serde_json::{Value, json};
// Development fixtures never inspect the machine's installation or account.
#[cfg(unix)]
pub(super) fn observe(root: &std::path::Path) -> Option<Value> {
    use std::os::unix::fs::MetadataExt;
    let root = crate::state::temporary(root).ok()?;
    let owner = root.metadata().ok()?.uid();
    let path = root.join("fixture-cloud-machine.json");
    marker::names(&path, owner, "runner").then(|| {
        let systemd = root
            .join("fixture-systemd")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir());
        json!({"cloud":true,"systemd":systemd})
    })
}

#[cfg(not(unix))]
pub(super) fn observe(_: &std::path::Path) -> Option<Value> {
    None
}

pub(super) fn guidance(a: &Value, lines: &mut Vec<String>) {
    let host = &a["_host"];
    if host["cloud"] != true {
        return;
    }
    lines.push(if host["systemd"] == true {
        "You are on a dedicated Linux cloud machine with passwordless `sudo`. Install a missing system tool with `sudo apt-get install -y <package>`. Check `free -h` and `df -h` before a large build. Start background work that must outlive its command with `systemd-run --user`, or send heavy jobs to `tico compute run`.".into()
    } else {
        "You are on a dedicated Linux cloud machine. When `sudo` is available, install a missing system tool with `sudo apt-get install -y <package>`. Check `free -h` and `df -h` before a large build.".into()
    });
}

#[cfg(unix)]
mod marker {
    use serde_json::Value;
    use std::{
        fs::{File, Metadata, symlink_metadata},
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
        path::Path,
    };

    const LIMIT: u64 = 64 * 1024;

    fn trusted(m: &Metadata, owner: u32) -> bool {
        m.uid() == owner && m.mode() & 0o022 == 0
    }

    /// The machine image writes this file for one login. Accept it only when
    /// nobody but its owner could have created or changed it.
    pub(super) fn names(path: &Path, owner: u32, login: &str) -> bool {
        read(path, owner).is_some_and(|marker| {
            let user = marker["user"].as_str().filter(|s| !s.is_empty());
            !login.is_empty() && marker.is_object() && user.unwrap_or("user") == login
        })
    }

    fn read(path: &Path, owner: u32) -> Option<Value> {
        let parent = symlink_metadata(path.parent()?).ok()?;
        if !parent.is_dir() || !trusted(&parent, owner) {
            return None;
        }
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || !trusted(&metadata, owner) || metadata.len() > LIMIT {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(LIMIT).read_to_end(&mut bytes).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::marker::names;
    use anyhow::Result;
    use std::{
        fs::{self, Permissions},
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        path::PathBuf,
    };

    fn sample(text: &str) -> Result<(tempfile::TempDir, PathBuf, u32)> {
        let dir = tempfile::tempdir()?;
        fs::set_permissions(dir.path(), Permissions::from_mode(0o755))?;
        let path = dir.path().join("sample.json");
        fs::write(&path, text)?;
        fs::set_permissions(&path, Permissions::from_mode(0o644))?;
        let owner = fs::metadata(&path)?.uid();
        Ok((dir, path, owner))
    }

    #[test]
    fn a_marker_applies_to_its_owner_and_login() -> Result<()> {
        let (_dir, path, owner) = sample(r#"{"user":"runner","other":1}"#)?;
        assert!(names(&path, owner, "runner"));
        for login in ["", "user", "else"] {
            assert!(!names(&path, owner, login));
        }
        assert!(!names(&path, owner.wrapping_add(1), "runner"));
        for text in ["{}", r#"{"user":""}"#] {
            let (_dir, path, owner) = sample(text)?;
            assert!(names(&path, owner, "user") && !names(&path, owner, "runner"));
        }
        Ok(())
    }

    #[test]
    fn writable_linked_missing_or_malformed_markers_are_ignored() -> Result<()> {
        for text in ["", "broken", r#"["user"]"#, "null"] {
            let (_dir, path, owner) = sample(text)?;
            assert!(!names(&path, owner, "user"), "{text}");
        }
        let (dir, path, owner) = sample("{}")?;
        let link = dir.path().join("link.json");
        symlink(&path, &link)?;
        assert!(!names(&link, owner, "user"));
        assert!(!names(&dir.path().join("absent.json"), owner, "user"));
        fs::set_permissions(&path, Permissions::from_mode(0o664))?;
        assert!(!names(&path, owner, "user"));
        fs::set_permissions(&path, Permissions::from_mode(0o644))?;
        assert!(names(&path, owner, "user"));
        fs::set_permissions(dir.path(), Permissions::from_mode(0o777))?;
        assert!(!names(&path, owner, "user"));
        Ok(())
    }
}
