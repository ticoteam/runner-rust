//! Places no removal may touch, and symlinks that lead to them. Paths compare
//! without regard to case, since the fixture may sit on such a filesystem.
use super::Snapshot;
use std::{
    ffi::OsString,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

/// Sign-ins, credentials and browser profiles relative to the home folder.
const PRIVATE: &[&str] = &[
    ".aws",
    ".azure",
    ".cache/chromium",
    ".cache/google-chrome",
    ".cache/ms-playwright",
    ".claude",
    ".claude.json",
    ".codex",
    ".config/chromium",
    ".config/gcloud",
    ".config/gh",
    ".config/google-chrome",
    ".config/tico",
    ".docker",
    ".gemini",
    ".git-credentials",
    ".gitconfig",
    ".gnupg",
    ".kube",
    ".local/share/keyrings",
    ".mozilla",
    ".netrc",
    ".npmrc",
    ".password-store",
    ".pi",
    ".pypirc",
    ".ssh",
];

/// Folder and leading text of names that vary by version or product.
const PRIVATE_FAMILIES: &[(&str, &str)] = &[
    ("", ".antigravity"),
    ("", ".yarnrc"),
    (".config", "claude"),
    (".local/share", "claude"),
];

/// Undo dots by text alone and fold case. None when the path climbs out.
fn folded(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name.to_string_lossy().to_lowercase()),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    Some(out)
}

fn related(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Whether a fixture path is, holds or sits inside a protected place.
pub(super) fn refuses(rel: &Path, snap: &Snapshot) -> bool {
    let Some(path) = folded(rel) else {
        return true;
    };
    let kept = snap
        .keep
        .iter()
        .filter(|keep| !keep.as_os_str().is_empty())
        .any(|keep| folded(keep).is_none_or(|keep| related(&path, &keep)));
    let home = Path::new("home");
    kept || PRIVATE
        .iter()
        .any(|entry| related(&path, &home.join(entry)))
        || PRIVATE_FAMILIES.iter().any(|(folder, stem)| {
            let folder = home.join(folder);
            folder.starts_with(&path)
                || path
                    .strip_prefix(&folder)
                    .ok()
                    .and_then(|rest| rest.iter().next())
                    .is_some_and(|name| name.to_string_lossy().starts_with(stem))
        })
}

/// The disposable root under both of its spellings. A temporary folder is
/// often reached through a system symlink.
struct Fixture<'a> {
    given: &'a Path,
    real: PathBuf,
}

impl Fixture<'_> {
    fn inside<'p>(&self, path: &'p Path) -> Option<&'p Path> {
        path.strip_prefix(&self.real)
            .or_else(|_| path.strip_prefix(self.given))
            .ok()
    }

    fn denied(&self, path: &Path, snap: &Snapshot) -> bool {
        self.real.starts_with(path)
            || self.given.starts_with(path)
            || self.inside(path).is_some_and(|rel| refuses(rel, snap))
    }
}

fn queue(todo: &mut Vec<OsString>, path: &Path) {
    todo.extend(path.components().rev().map(|c| c.as_os_str().to_owned()));
}

/// Read a link met during a scan. Returns its text when neither the path as
/// written nor the place it resolves to is protected. Only links inside the
/// fixture and off simulated mounts are read; anything beyond is left alone.
pub(super) fn harmless_link(root: &Path, link: &Path, snap: &Snapshot) -> Option<Vec<u8>> {
    let target = link.read_link().ok()?;
    let fixture = Fixture {
        given: root,
        real: root.canonicalize().ok()?,
    };
    // The scan reached this folder through real directories only.
    let parent = fixture.real.join(fixture.inside(link.parent()?)?);

    let mut written = PathBuf::new();
    for part in parent.join(&target).components() {
        match part {
            Component::ParentDir => {
                written.pop();
            }
            Component::CurDir => {}
            other => written.push(other),
        }
    }
    if fixture.denied(&written, snap) {
        return None;
    }

    let mut at = parent;
    let mut todo = Vec::new();
    queue(&mut todo, &target);
    let mut hops = 40;
    while let Some(part) = todo.pop() {
        if part == "." {
            continue;
        }
        if part == ".." {
            at.pop();
            continue;
        }
        // An absolute target starts with the root component, replacing `at`.
        at.push(part);
        let Some(rel) = fixture.inside(&at) else {
            continue;
        };
        if rel.as_os_str().is_empty() || snap.mounts.iter().any(|m| rel.starts_with(m)) {
            continue;
        }
        match fixture.real.join(rel).read_link() {
            Ok(next) if hops > 0 => {
                hops -= 1;
                at.pop();
                queue(&mut todo, &next);
            }
            Ok(_) => return None,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => return None,
            // Missing, or an ordinary entry.
            Err(_) => {}
        }
    }
    (!fixture.denied(&at, snap)).then(|| target.as_os_str().as_encoded_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_folders_are_refused_from_above_within_and_in_any_case() {
        let snap = Snapshot {
            keep: ["tmp/state/../runner", "workspace/config/profiles"]
                .map(PathBuf::from)
                .into(),
            ..Default::default()
        };
        let mut places: Vec<PathBuf> = PRIVATE.iter().map(|p| Path::new("home").join(p)).collect();
        places.extend(PRIVATE_FAMILIES.iter().map(|(folder, stem)| {
            Path::new("home")
                .join(folder)
                .join(format!("{stem}-version"))
        }));
        places.extend(["tmp/runner", "workspace/config/profiles", "home/.SSH"].map(PathBuf::from));
        for place in &places {
            assert!(refuses(place, &snap), "{}", place.display());
            assert!(refuses(&place.join("inner/file"), &snap));
            assert!(refuses(place.parent().unwrap(), &snap));
        }
        assert!(refuses(Path::new("home/.cache/pip/../../.ssh/id"), &snap));
        assert!(refuses(Path::new("../outside"), &snap));
        for cache in super::super::inventory::CACHES {
            assert!(!refuses(&Path::new("home").join(cache), &snap), "{cache}");
        }
        for ordinary in ["tmp/state", "workspace/tasks/t/target", "home/.sshd"] {
            assert!(!refuses(Path::new(ordinary), &snap), "{ordinary}");
        }
    }
}
