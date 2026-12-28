use super::*;

#[test]
fn only_a_git_entry_that_leads_nowhere_counts_as_a_leftover() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("app");
    let dot = dir.join(".git");
    fs::create_dir(&dir)?;
    assert!(!holds_checkout(&dir)?);
    fs::create_dir(tmp.path().join("registration"))?;
    fs::write(tmp.path().join("file"), "")?;
    for (body, holds) in [
        ("gitdir: /nonexistent/worktree\n", false),
        ("gitdir: ../file/worktree\n", false),
        ("gitdir: \n", false),
        ("", false),
        ("cut sho", false),
        ("gitdir: ../registration\r\n", true),
    ] {
        fs::write(&dot, body)?;
        assert_eq!(holds_checkout(&dir)?, holds, "{body:?}");
    }
    // Unreadable as text or too long to be a pointer, so left for a person.
    fs::write(&dot, b"gitdir: \xff")?;
    assert!(holds_checkout(&dir)?);
    fs::write(&dot, "x".repeat(4096))?;
    assert!(holds_checkout(&dir)?);
    fs::remove_file(&dot)?;
    fs::create_dir_all(dot.join("objects"))?;
    assert!(!holds_checkout(&dir)?);
    // A damaged HEAD may still belong to a repository worth repairing.
    fs::write(dot.join("HEAD"), "")?;
    assert!(holds_checkout(&dir)?);
    Ok(())
}

#[test]
fn nested_checkouts_and_oversized_folders_are_refused() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    fs::write(tmp.path().join(".git"), "broken")?;
    fs::create_dir_all(tmp.path().join("a/b"))?;
    no_nested_checkout(tmp.path(), 3)?;
    let error = no_nested_checkout(tmp.path(), 2).unwrap_err();
    assert_eq!(error.to_string(), "it is too large to inspect");
    fs::write(tmp.path().join("a/b/.git"), "gitdir: elsewhere")?;
    let error = no_nested_checkout(tmp.path(), 10).unwrap_err();
    assert_eq!(error.to_string(), "it contains another checkout");
    Ok(())
}
