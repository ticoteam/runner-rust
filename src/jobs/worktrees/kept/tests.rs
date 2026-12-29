use super::*;
use serde_json::json;

const STAMP: &str = "20260304T050607Z";

#[test]
fn long_names_keep_distinct_paths_and_the_note_fits() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let prefix = "q".repeat(40);
    assert_eq!(label(&prefix), prefix);
    let one = tmp.path().join(format!("{prefix}1"));
    let two = tmp.path().join(format!("{prefix}2"));
    let slot = available(tmp.path(), &one, STAMP)?;
    fs::create_dir(&slot)?;
    assert_eq!(newest(&two), None);
    let folder = newest(&one).unwrap();
    let mut answer = json!({});
    let input = json!({"restore_source":"台".repeat(100)});
    annotate(&one, &input, &mut answer);
    let note = answer["restore_source"].as_str().unwrap();
    assert_eq!(note.chars().count(), 100);
    assert!(note.starts_with(&format!("Kept earlier files in {folder}; 台")));
    Ok(())
}

#[test]
fn literal_hash_lookalike_cannot_claim_an_encoded_folder() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let long = "e".repeat(72);
    let checkout = tmp.path().join(&long);
    let encoded = label(&long);
    assert_eq!(encoded.len(), 40);
    fs::create_dir(available(tmp.path(), &checkout, STAMP)?)?;
    assert!(newest(&checkout).is_some());
    assert_eq!(newest(&tmp.path().join(encoded)), None);
    Ok(())
}

#[test]
fn health_delimiters_and_unicode_are_encoded() {
    assert_eq!(label("V1.2_rc-3"), "V1.2_rc-3");
    assert_eq!(label("hello world"), "hello_world~d58b3fa7");
    let encoded = label("demo;猫");
    assert!(encoded.starts_with("demo__~"));
    assert_eq!(encoded.len(), 15);
    assert_ne!(encoded, label("demo__"));
    assert_ne!(encoded, label("demo;犬"));
}

#[test]
fn only_ascii_timestamp_directories_count() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let checkout = tmp.path().join("lib");
    let holder = directory(tmp.path(), HOLDER)?;
    for invalid in [
        "lib-２０２６０３０４T０５０６０７Z",
        "lib-20260304T050607Z-２",
        "lib-20260304T050607Z-+2",
        "lib-20260304T050607Z-",
        "lib-sub-20260304T050607Z",
    ] {
        fs::create_dir(holder.join(invalid))?;
    }
    fs::write(holder.join("lib-20290304T050607Z"), "ordinary file")?;
    assert_eq!(newest(&checkout), None);
    fs::create_dir(holder.join(format!("lib-{STAMP}")))?;
    assert_eq!(newest(&checkout), Some(format!("{HOLDER}/lib-{STAMP}")));
    Ok(())
}

#[test]
fn simultaneous_names_increment_and_sort_numerically() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let checkout = tmp.path().join("docs");
    let first = available(tmp.path(), &checkout, STAMP)?;
    fs::write(&first, "original")?;
    for n in 2..=10 {
        let slot = available(tmp.path(), &checkout, STAMP)?;
        assert_eq!(slot, first.with_file_name(format!("docs-{STAMP}-{n}")));
        fs::create_dir(slot)?;
    }
    let last = format!("{HOLDER}/docs-{STAMP}-10");
    assert_eq!(newest(&checkout), Some(last));
    let next = available(tmp.path(), &checkout, "20260304T050608Z")?;
    fs::create_dir(next)?;
    let latest = newest(&checkout).unwrap();
    assert_eq!(latest, ".left-behind/docs-20260304T050608Z");
    assert_eq!(fs::read_to_string(first)?, "original");
    Ok(())
}

#[test]
fn a_new_checkout_cannot_target_saved_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for holder in [HOLDER, ".LEFT-BEHIND"] {
        let path = format!("tasks/issue/{holder}/docs-{STAMP}");
        assert!(super::super::safe_path(tmp.path(), &path).is_err());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_neither_redirect_nor_count_as_preserved_directories() -> Result<()> {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir()?;
    let checkout = tmp.path().join("src");
    let holder = tmp.path().join(HOLDER);
    let sibling = directory(tmp.path(), "sibling")?;
    fs::create_dir(sibling.join(format!("src-{STAMP}")))?;
    symlink(&sibling, &holder)?;
    assert!(available(tmp.path(), &checkout, STAMP).is_err());
    assert_eq!(newest(&checkout), None);
    fs::remove_file(&holder)?;
    fs::create_dir(&holder)?;
    symlink(sibling, holder.join(format!("src-{STAMP}")))?;
    symlink("missing", holder.join(format!("src-{STAMP}-2")))?;
    assert_eq!(newest(&checkout), None);
    let next = available(tmp.path(), &checkout, STAMP)?;
    assert_eq!(next, holder.join(format!("src-{STAMP}-3")));
    Ok(())
}
