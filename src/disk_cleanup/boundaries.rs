//! Limits set by mounts and open files. Every reading is supplied by the
//! fixture. Nothing here opens the host's mount table or process list.
use super::Snapshot;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Decode the mount point column of mountinfo text. An entry that cannot be
/// understood makes the entire table unusable.
fn mount_points(table: &str) -> Option<BTreeSet<PathBuf>> {
    table
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let point = unescape(line.split(' ').nth(4)?)?;
            Some(PathBuf::from(point.strip_prefix('/')?))
        })
        .collect()
}

fn unescape(field: &str) -> Option<String> {
    let mut chunks = field.split('\\');
    let mut bytes = chunks.next()?.as_bytes().to_vec();
    for chunk in chunks {
        let code = chunk.get(..3)?;
        if !code.bytes().all(|digit| matches!(digit, b'0'..=b'7')) {
            return None;
        }
        bytes.push(u8::from_str_radix(code, 8).ok()?);
        bytes.extend_from_slice(&chunk.as_bytes()[3..]);
    }
    String::from_utf8(bytes).ok()
}

/// Fold the synthetic table into the listed mounts. The workspace may be a
/// mount of its own: it defines the volume being cleaned. The other two roots
/// need a volume reading that places them on the same device.
pub(super) fn settle_mounts(snap: &mut Snapshot) {
    if let Some(table) = snap.mount_table.take() {
        match mount_points(&table) {
            Some(points) => snap.mounts.extend(points),
            None => snap.mounts_unknown = true,
        }
    }
    let volumes = &snap.volumes;
    snap.mounts.retain(|point| match point.to_str() {
        Some("" | "workspace") => false,
        Some(name @ ("home" | "tmp")) => volumes.get(name).is_none_or(|v| v.device != 0),
        _ => true,
    });
}

/// A process holds a candidate by having something open beneath it, or by
/// working in the task or data folder around it. A process sitting in a shared
/// parent such as the workspace itself says nothing about the candidate.
pub(super) fn holds(rel: &Path, held: &BTreeSet<PathBuf>) -> bool {
    let mut parts = rel.iter().map(|part| part.to_str());
    let owner = match (parts.next().flatten(), parts.next().flatten()) {
        (Some("workspace"), Some("tasks")) => 3,
        (Some("workspace"), Some(name)) if name.ends_with(".data") => 2,
        _ => usize::MAX,
    };
    held.iter().any(|open| {
        open.starts_with(rel) || (rel.starts_with(open) && open.components().count() >= owner)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_table_decodes_octal_paths_and_rejects_damaged_rows() {
        let row = |at: &str| format!("36 29 8:1 /src {at} rw,relatime - ext4 /dev/fake rw\n");
        let table = row("/") + &row("/workspace/t\\0402/a\\134b") + &row("/tmp/caf\\303\\251");
        let expected = ["", "workspace/t 2/a\\b", "tmp/caf\u{e9}"].map(PathBuf::from);
        assert_eq!(mount_points(&table), Some(expected.into()));
        assert_eq!(mount_points(""), Some(BTreeSet::new()));
        for bad in [
            "36 29 8:1".to_owned(),
            row("relative"),
            row("/tmp/\\04"),
            row("/tmp/\\999"),
            row("/tmp/\\777"),
            row("/tmp/\\377"),
        ] {
            assert_eq!(mount_points(&(row("/") + &bad)), None, "{bad}");
        }
    }

    #[test]
    fn holds_reach_the_owning_folder_but_not_shared_parents() {
        for (candidate, open, expected) in [
            ("tmp/a", "tmp/a/log", true),
            ("tmp/a", "tmp/ab/log", false),
            ("tmp/a", "tmp", false),
            ("home/.cache/pip", "home/.cache", false),
            ("workspace/tasks/t/r/target", "workspace/tasks/t/r", true),
            ("workspace/tasks/t/r/target", "workspace/tasks/t", true),
            ("workspace/tasks/t/r/target", "workspace/tasks", false),
            ("workspace/bot-a.data/r", "workspace/bot-a.data", true),
            ("workspace/bot-a.data", "workspace", false),
        ] {
            let held = BTreeSet::from([PathBuf::from(open)]);
            assert_eq!(holds(Path::new(candidate), &held), expected, "{open}");
        }
    }
}
