use anyhow::Result;
use runner_rust::{
    isolation::{AttemptSpace, Launch, recover},
    state::Store,
};
use serde_json::json;
use std::{collections::BTreeMap, ffi::OsString, fs};
use tokio::process::Command;

fn environment(paths: &Launch) -> BTreeMap<OsString, OsString> {
    let mut cmd = Command::new("fixture");
    cmd.env_clear();
    paths.configure(&mut cmd);
    let command = cmd.as_std();
    assert!(command.get_current_dir() == Some(paths.folder.as_path()));
    command
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.unwrap().to_owned()))
        .collect()
}

#[test]
fn opt_in_bot_workspace_survives_hops_but_homes_follow_sessions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store(tmp.path().canonicalize()?);
    let open = |bot| AttemptSpace::open(&store, &json!({"bot":bot}), true);
    let mut owner = open("owner")?;
    let first = owner.paths("session-a", None, false)?;
    let next = owner.paths("session-b", None, false)?;
    let other = open("other")?.paths("session-c", None, false)?;
    assert!(first.folder != first.home && first.home != next.home);
    fs::write(first.folder.join("note"), "synthetic")?;
    assert_eq!(fs::read_to_string(next.folder.join("note"))?, "synthetic");
    assert!(!other.folder.join("note").exists());
    assert_eq!(owner.binding(), open("owner")?.binding());
    assert_ne!(owner.binding(), open("other")?.binding());
    let same = open("owner")?.paths("session-a", None, false)?;
    assert!(first.folder == same.folder && first.home == same.home);
    let checkout = store.0.join("fixture-checkout");
    fs::create_dir(&checkout)?;
    let placed = owner.paths("session-d", Some(&checkout), false)?;
    assert!(placed.folder == checkout && placed.folder != placed.home);
    let mut standard = AttemptSpace::open(&store, &json!({}), false)?;
    let ordinary = standard.paths("python", None, false)?;
    assert!(ordinary.home == ordinary.folder);
    assert_eq!(environment(&ordinary).len(), 2);
    assert!(standard.binding().is_none());
    Ok(())
}

#[test]
fn legacy_personal_values_do_not_expose_the_bot_workspace() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store(tmp.path().canonicalize()?);
    let cases = json!([[null,false],[0,false],[false,false],["",false],[[],false],[{},false],
                       [true,true],[1,true],["room",true],[[0],true],[{"scope":"chat"},true]]);
    for pair in cases.as_array().unwrap() {
        let claim = json!({"id":"private","bot":"demo","personal":pair[0]});
        let mut space = AttemptSpace::open(&store, &claim, true)?;
        let private = pair[1].as_bool().unwrap();
        assert_eq!(space.personal(), private);
        let paths = space.paths("session", None, false)?;
        assert_eq!(
            paths.folder.starts_with(store.0.join("turn-spaces")),
            private
        );
        drop(space);
        assert_eq!(paths.folder.exists(), !private);
    }
    Ok(())
}

#[test]
fn gateway_home_is_private_for_the_attempt_and_absent_from_subscription_hops() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store(tmp.path().canonicalize()?);
    let open = || AttemptSpace::open(&store, &json!({"bot":"owner"}), true);
    let mut one = open()?;
    let mut two = open()?;
    let paths = one.paths("first", None, true)?;
    let env = environment(&paths);
    assert_eq!(env.len(), 7);
    for (name, suffix) in [
        ("HOME", ""),
        ("TMPDIR", ""),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
    ] {
        let path = if suffix.is_empty() {
            paths.home.clone()
        } else {
            paths.home.join(suffix)
        };
        assert!(env.get(std::ffi::OsStr::new(name)) == Some(&path.into_os_string()));
    }
    assert!(env[std::ffi::OsStr::new("PYTHONNOUSERSITE")] == "1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(paths.home.metadata()?.permissions().mode() & 0o777, 0o700);
    }
    fs::write(paths.home.join("one"), "scratch")?;
    let fallback = one.paths("fallback", None, true)?;
    assert!(fallback.home.join("one").is_file());
    let subscription = one.paths("first", None, false)?;
    assert!(subscription.home != paths.home && subscription.folder == paths.folder);
    assert_eq!(environment(&subscription).len(), 2);
    let sibling = two.paths("sibling", None, true)?;
    assert!(!sibling.home.join("one").exists());
    drop(one);
    assert!(!paths.home.exists() && sibling.home.exists() && subscription.home.exists());
    Ok(())
}

#[tokio::test]
async fn cancelled_page_and_relationship_leave_no_workspace() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store(tmp.path().canonicalize()?);
    for (claim, page) in [
        (
            json!({"id":"page","personal":true,"make_page":{"task":{}}}),
            true,
        ),
        (json!({"id":"link","lane":"entity:sample"}), false),
    ] {
        let mut space = AttemptSpace::open(&store, &claim, true)?;
        assert!(space.disposable() && space.scratch() && !space.personal());
        let paths = space.paths("first", None, false)?;
        let marker = paths.folder.join(".tico-make-page-attempt");
        assert_eq!(marker.exists(), page);
        if page {
            assert_eq!(fs::read_to_string(marker)?, "page");
        }
        let other = space.paths("second", None, true)?;
        assert!(other.folder == paths.folder && other.home != paths.folder);
        for env in [environment(&paths), environment(&other)] {
            for name in ["HUB_WORKSPACE", "TICO_PROJECTS_DIR"] {
                assert!(env[std::ffi::OsStr::new(name)] == paths.folder.as_os_str());
            }
        }
        let task = tokio::spawn(async move {
            std::future::pending::<()>().await;
            drop(space);
        });
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!paths.folder.exists() && !other.home.exists());
    }
    Ok(())
}

#[test]
fn startup_reclaims_only_marked_inactive_scratch() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store(tmp.path().canonicalize()?);
    let row = json!({"id":"active","lane":"entity:x"});
    let mut active = AttemptSpace::open(&store, &row, false)?;
    let paths = active.paths("first", None, false)?;
    let parent = store.0.join("turn-spaces");
    let stale = parent.join("turn-stale");
    let unrelated = parent.join("turn-unrelated");
    fs::create_dir(&stale)?;
    fs::create_dir(&unrelated)?;
    fs::write(stale.join(".fixture-lease"), "")?;
    fs::write(stale.join("old"), "leftover")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&unrelated, stale.join("link"))?;
    recover(&store)?;
    recover(&store)?;
    assert!(!stale.exists() && paths.folder.exists() && unrelated.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn invalid_identifiers_and_links_cannot_redirect_fixture_setup() -> Result<()> {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir()?;
    let store = Store(tmp.path().canonicalize()?);
    let sibling = tempfile::tempdir()?;
    assert!(AttemptSpace::open(&store, &json!({"bot":"../bot"}), true).is_err());
    let row = json!({"id":"../id","lane":"entity:bad"});
    assert!(AttemptSpace::open(&store, &row, false).is_err());
    let mut normal = AttemptSpace::open(&store, &json!({}), false)?;
    assert!(normal.paths("../key", None, false).is_err());
    fs::create_dir_all(store.0.join("work"))?;
    symlink(sibling.path(), store.0.join("work/key"))?;
    assert!(normal.paths("key", None, false).is_err());
    symlink(sibling.path(), store.0.join("turn-spaces"))?;
    assert!(normal.paths("key", None, true).is_err());
    assert!(recover(&store).is_err());
    assert!(sibling.path().read_dir()?.next().is_none());
    Ok(())
}
