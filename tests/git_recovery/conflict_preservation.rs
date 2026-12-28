use super::{Fixture, git, git_bytes};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
enum Merge {
    Text,
    ModifyDelete,
    InvalidBytes,
    ReplacementName,
    #[cfg(target_os = "linux")]
    InvalidName,
}

async fn merging(case: Merge) -> Result<Fixture> {
    let mut f = Fixture::with_files(json!({
        "one":"base\n", "two":"base\n", "note":"original\n", "gone":"removed by main\n"
    }))
    .await?;
    f.row["task_closed"] = json!(true);
    for (dir, ours) in [(&f.tree, true), (&f.source, false)] {
        let first: &[u8] = match (case, ours) {
            (Merge::InvalidBytes, true) => b"left \xff\n",
            (Merge::InvalidBytes, false) => b"right \xfe\n",
            (_, true) => b"task one\n",
            (_, false) => b"main one\n",
        };
        fs::write(dir.join("one"), first)?;
        if ours {
            fs::write(dir.join("two"), "task two\n")?;
        } else {
            if matches!(case, Merge::ModifyDelete) {
                fs::remove_file(dir.join("two"))?;
            } else {
                fs::write(dir.join("two"), "main two\n")?;
            }
            fs::remove_file(dir.join("gone"))?;
            fs::write(dir.join("copy"), "original\n")?;
            fs::write(dir.join("x[1].txt"), "main\n")?;
            fs::write(dir.join("x1.txt"), "sibling\n")?;
            match case {
                Merge::ReplacementName => fs::write(dir.join("odd\u{fffd}"), "main\n")?,
                #[cfg(target_os = "linux")]
                Merge::InvalidName => {
                    use std::os::unix::ffi::OsStrExt;
                    fs::write(dir.join(std::ffi::OsStr::from_bytes(b"odd\xff")), "main\n")?;
                }
                _ => {}
            }
        }
        git(dir, &["add", "-A"])?;
        git(dir, &["commit", "-qm", "diverge"])?;
    }
    f.run("refresh").await?;
    git_bytes(&f.tree, &["merge", "origin/main"], 1)?;
    assert!(!git_bytes(&f.tree, &["ls-files", "-u", "-z"], 0)?.is_empty());
    Ok(f)
}

// Record empty directories too. None distinguishes them from empty files.
type Files = BTreeMap<PathBuf, (Option<Vec<u8>>, fs::Permissions)>;

fn files(dir: &Path) -> Result<Files> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(dir.join(&folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            let meta = entry.metadata()?;
            let contents = if meta.is_dir() {
                pending.push(path.clone());
                None
            } else {
                assert!(meta.is_file());
                Some(fs::read(entry.path())?)
            };
            entries.insert(path, (contents, meta.permissions()));
        }
    }
    Ok(entries)
}

async fn kept(f: &Fixture) -> Result<()> {
    let state = || -> Result<_> {
        Ok((
            git(&f.tree, &["symbolic-ref", "HEAD"])?,
            git(&f.tree, &["rev-parse", "--verify", "HEAD"])?,
            git(&f.tree, &["rev-parse", "--verify", "MERGE_HEAD"])?,
            git_bytes(&f.tree, &["ls-files", "--stage", "-v", "-z"], 0)?,
            files(&f.tree)?,
            fs::read(&f.record)?,
            git(&f.source, &["show-ref", "--heads"])?,
            git(&f.tree, &["rev-parse", "--verify", "AUTO_MERGE^{tree}"])?,
        ))
    };
    let before = state()?;
    assert!(!before.6.contains("refs/heads/wip/"));
    assert!(f.run("remove").await.is_err());
    assert!(state()? == before, "cleanup changed a retained merge");
    Ok(())
}

#[tokio::test]
async fn manual_partial_and_complete_resolutions_stay_in_place() -> Result<()> {
    let f = merging(Merge::Text).await?;
    let one = f.tree.join("one");
    let original = fs::read_to_string(&one)?;
    assert!(original.contains("<<<<<<< "));
    for edit in [
        original.replace('\n', "\r\n"),
        original.replace("task one", "edited with markers"),
        "chosen manually\n".into(),
    ] {
        fs::write(&one, edit)?;
        kept(&f).await?;
    }
    git(&f.tree, &["add", "one"])?;
    kept(&f).await?;
    fs::write(f.tree.join("two"), "also resolved\n")?;
    git(&f.tree, &["add", "two"])?;
    assert!(git(&f.tree, &["ls-files", "-u"])?.is_empty());
    kept(&f).await
}

#[tokio::test]
async fn either_side_is_a_resolution_even_when_identical_to_a_parent() -> Result<()> {
    for (side, text) in [("--ours", "task one"), ("--theirs", "main one")] {
        let f = merging(Merge::Text).await?;
        git(&f.tree, &["checkout", side, "--", "one"])?;
        git(&f.tree, &["add", "one"])?;
        assert_eq!(git(&f.tree, &["show", ":one"])?, text);
        kept(&f).await?;
    }
    Ok(())
}

#[tokio::test]
async fn missing_side_and_recreated_deletion_keep_the_merge() -> Result<()> {
    let f = merging(Merge::ModifyDelete).await?;
    assert_eq!(fs::read(f.tree.join("two"))?, b"task two\n");
    kept(&f).await?;

    let f = merging(Merge::Text).await?;
    assert!(!f.tree.join("gone").exists());
    fs::write(f.tree.join("gone"), b"recreated\0\xff\n")?;
    kept(&f).await?;
    fs::remove_file(f.tree.join("gone"))?;
    fs::create_dir(f.tree.join("gone"))?;
    kept(&f).await?;
    fs::write(f.tree.join("gone/note"), b"unpublished\xff")?;
    kept(&f).await
}

#[tokio::test]
async fn added_deleted_and_literal_sibling_paths_keep_the_merge() -> Result<()> {
    let f = merging(Merge::Text).await?;
    fs::write(f.tree.join("x[1].txt"), "edited\n")?;
    kept(&f).await?;
    git(&f.tree, &["--literal-pathspecs", "add", "--", "x[1].txt"])?;
    assert_eq!(git(&f.tree, &["show", ":x1.txt"])?, "sibling");
    kept(&f).await?;

    let f = merging(Merge::Text).await?;
    fs::write(f.tree.join("new"), "added\n")?;
    git(&f.tree, &["add", "new"])?;
    kept(&f).await?;

    let f = merging(Merge::Text).await?;
    assert_eq!(
        fs::read(f.tree.join("note"))?,
        fs::read(f.tree.join("copy"))?
    );
    git(&f.tree, &["rm", "-q", "note"])?;
    kept(&f).await
}

#[cfg(unix)]
#[tokio::test]
async fn staged_and_hidden_disk_modes_are_preserved() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = merging(Merge::Text).await?;
    let path = f.tree.join("copy");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    git(&f.tree, &["update-index", "--chmod=+x", "copy"])?;
    assert!(git(&f.tree, &["ls-files", "-s", "copy"])?.starts_with("100755 "));
    kept(&f).await?;

    let f = merging(Merge::Text).await?;
    let path = f.tree.join("copy");
    git(&f.tree, &["update-index", "--assume-unchanged", "copy"])?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    kept(&f).await?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    fs::write(path, "changed behind the index\n")?;
    kept(&f).await
}

#[tokio::test]
async fn invalid_stages_and_lossy_rewrites_stay_in_place() -> Result<()> {
    let f = merging(Merge::InvalidBytes).await?;
    let path = f.tree.join("one");
    let bytes = fs::read(&path)?;
    assert!(std::str::from_utf8(&bytes).is_err());
    kept(&f).await?;
    fs::write(path, String::from_utf8_lossy(&bytes).as_bytes())?;
    kept(&f).await
}

#[tokio::test]
async fn ambiguous_merged_names_keep_the_merge() -> Result<()> {
    kept(&merging(Merge::ReplacementName).await?).await?;
    #[cfg(target_os = "linux")]
    kept(&merging(Merge::InvalidName).await?).await?;
    Ok(())
}

#[tokio::test]
async fn release_and_overlapping_operations_never_abort() -> Result<()> {
    let mut f = merging(Merge::Text).await?;
    f.row["release"] = json!(true);
    kept(&f).await?;
    f.row["release"] = Value::Null;
    let admin = git(&f.tree, &["rev-parse", "--absolute-git-dir"])?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    for name in ["CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        let file = Path::new(&admin).join(name);
        fs::write(&file, format!("{head}\n"))?;
        kept(&f).await?;
        fs::remove_file(file)?;
    }
    for name in ["rebase-merge", "rebase-apply"] {
        let dir = Path::new(&admin).join(name);
        fs::create_dir(&dir)?;
        kept(&f).await?;
        fs::remove_dir(dir)?;
    }
    Ok(())
}

#[tokio::test]
async fn only_safe_unrelated_edits_are_saved_with_the_task_side() -> Result<()> {
    for bytes in [b"plain\n".as_slice(), b"raw \xff\n"] {
        let mut f = merging(Merge::Text).await?;
        let note = f.tree.join("note");
        fs::write(&note, "token=synthetic\n")?;
        kept(&f).await?;
        fs::write(&note, bytes)?;
        f.row["task_closed"] = Value::Null;
        kept(&f).await?;
        f.row["task_closed"] = json!(true);
        assert_eq!(f.run("remove").await?["state"], "removed");
        assert!(!f.tree.exists());
        for (name, expected) in [
            ("note", bytes),
            ("one", b"task one\n"),
            ("two", b"task two\n"),
            ("gone", b"removed by main\n"),
        ] {
            let object = format!("wip/link:{name}");
            assert_eq!(git_bytes(&f.source, &["show", &object], 0)?, expected);
        }
        let saved = git(&f.source, &["ls-tree", "--name-only", "wip/link"])?;
        assert!(
            !saved
                .lines()
                .any(|n| matches!(n, "copy" | "x[1].txt" | "x1.txt"))
        );
    }
    Ok(())
}
