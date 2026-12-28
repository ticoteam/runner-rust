//! Git's merge-tree --write-tree -z --no-messages protocol. A conflict
//! still produces a tree. Only a complete conflict list can justify abort.
use super::revision;
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

#[derive(Debug)]
pub(super) enum Replay<'a> {
    Clean(&'a str),
    Conflicts { tree: &'a str, records: &'a str },
}

pub(super) fn parse(code: Option<i32>, output: &str) -> Result<Replay<'_>> {
    ensure!(matches!(code, Some(0 | 1)), "merge-tree failed");
    let data = output
        .strip_suffix('\0')
        .context("truncated merge-tree output")?;
    match (code, data.split_once('\0')) {
        (Some(0), None) => Ok(Replay::Clean(revision(data)?)),
        (Some(1), Some((tree, records))) => {
            // Permit the empty record separating conflicts from messages.
            let records = records.strip_suffix('\0').unwrap_or(records);
            ensure!(
                records.split('\0').all(|s| !s.is_empty()),
                "missing merge conflict"
            );
            Ok(Replay::Conflicts {
                tree: revision(tree)?,
                records,
            })
        }
        _ => bail!("unexpected merge-tree output"),
    }
}

/// Index each path once, with a slot for the base, ours and theirs.
/// The sole supported mode is checked for both the replay and the index.
pub(super) fn stages(records: &str) -> Result<BTreeMap<&str, [Option<&str>; 3]>> {
    let mut rows = BTreeMap::new();
    for row in records.split('\0') {
        let (metadata, path) = row.split_once('\t').context("invalid merge stage")?;
        let mut fields = metadata.split(' ');
        ensure!(fields.next() == Some("100644"), "unsupported conflict mode");
        let blob = revision(fields.next().context("missing merge blob")?)?;
        let slot = match fields.next() {
            Some("1") => 0,
            Some("2") => 1,
            Some("3") => 2,
            _ => bail!("invalid merge stage"),
        };
        ensure!(
            !path.is_empty() && fields.next().is_none(),
            "invalid merge record"
        );
        let entry = rows.entry(path).or_insert([None; 3]);
        ensure!(entry[slot].replace(blob).is_none(), "ambiguous merge stage");
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_only_complete_trees_written_by_git() -> Result<()> {
        for size in [40, 64] {
            let id = "a".repeat(size);
            let clean = format!("{id}\0");
            assert!(matches!(parse(Some(0),&clean)?, Replay::Clean(tree) if tree == id));
            for code in [None, Some(1), Some(128), Some(129)] {
                assert!(parse(code, &clean).is_err());
            }
            let row = format!("100644 {id} 2\tfile\tname");
            let conflict = format!("{id}\0{row}\0");
            let Replay::Conflicts { tree, records } = parse(Some(1), &conflict)? else {
                panic!()
            };
            assert_eq!(tree, id);
            assert_eq!(
                stages(records)?["file\tname"],
                [None, Some(id.as_str()), None]
            );
            assert!(parse(Some(0), &conflict).is_err());
            assert!(parse(Some(1), conflict.trim_end_matches('\0')).is_err());
            assert!(stages(&format!("{row}\0{row}")).is_err());
            assert!(stages(&format!("100644 {id} 2 extra\tfile")).is_err());
        }
        for malformed in ["", "not a tree\0", "usage: git merge-tree\n", "aabbcc\0"] {
            assert!(parse(Some(0), malformed).is_err());
        }
        Ok(())
    }
}
