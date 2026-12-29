//! Scratch clones, late edits, linked checkouts and fetches during a low-disk
//! pass. Repositories are synthetic files or a disposable local Git fixture.
use runner_rust::disk_cleanup::{DiskCleanup, Request, Snapshot, Sweep};
use serde_json::{Value, json};
use std::{fs, path::Path};

const GIB: u64 = 1 << 30;
const NOW: u64 = 1_800_000_000;
const APP: &str = "workspace/tasks/done/app";

fn reading(mut extra: Value) -> Snapshot {
    let mut base =
        json!({"total_bytes":100*GIB,"free_bytes":GIB,"now":NOW,"held":[],"assigned":[]});
    base.as_object_mut()
        .unwrap()
        .append(extra.as_object_mut().unwrap());
    Snapshot::from_fixture(&base).unwrap()
}

fn exists(disk: &DiskCleanup, path: &str) -> bool {
    disk.root().join(path).symlink_metadata().is_ok()
}

fn kept_for(disk: &DiskCleanup, cause: &str) -> u64 {
    let report = disk.report().unwrap();
    let rows = report["blocked"].as_array().cloned().unwrap_or_default();
    rows.iter()
        .filter(|row| row["cause"] == cause)
        .map(|row| row["count"].as_u64().unwrap())
        .sum()
}

fn put(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A clone whose own source is named after credentials and tokens.
fn scratch(data: &mut Snapshot, entry: &str) {
    for rel in [
        ".git/HEAD",
        "backend/credentials.py",
        "docs/credentials.md",
        "src/credentials/mod.rs",
        "src/token.ts",
    ] {
        data.files
            .insert(format!("tmp/{entry}/repo/{rel}").into(), "synthetic".into());
    }
}

/// A finished task's checkout with one cache, vouched for by the provider.
fn finished_checkout(git: &str) -> Snapshot {
    let mut data = reading(json!({
        "worktrees":[{"path":"tasks/done/app","owner":"bot:qa","task_status":"done"}],
        "published":[APP]
    }));
    for (rel, text) in [
        (".git", git),
        ("src/main.rs", "before"),
        ("build/kept.js", "before"),
        ("node_modules/lib/index.js", "cache"),
    ] {
        data.files
            .insert(format!("{APP}/{rel}").into(), text.into());
    }
    for rel in ["src/main.rs", "build/kept.js"] {
        data.tracked.insert(format!("{APP}/{rel}").into());
    }
    data
}

#[test]
fn sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not() {
    for secret in [
        "backend/credentials.json",
        "backend/credentials",
        "backend/.credentials.json",
        "src/credentials/auth.json",
        "src/credentials/local/server.key",
        "src/credentials/api-token.txt",
        "src/credentials/settings.json",
        "lib/site-packages/saved/auth.json",
        "node_modules/saved/auth.json",
    ] {
        for late in [false, true] {
            let mut disk = DiskCleanup::new().unwrap();
            let mut data = reading(json!({}));
            scratch(&mut data, "qa-1");
            scratch(&mut data, "qa-2");
            let path = format!("tmp/qa-1/repo/{secret}");
            if !late {
                data.files.insert(path.clone().into(), "synthetic".into());
            }
            let root = disk.root().to_owned();
            disk.check_with_refresh(&data, |_| {
                if late {
                    put(&root, &path, "synthetic");
                }
            })
            .unwrap();
            assert!(exists(&disk, &path), "{secret}, late {late}");
            assert!(exists(&disk, "tmp/qa-1/repo/src/token.ts"), "{secret}");
            assert_eq!(kept_for(&disk, "credential_name"), 1, "{secret}");
            assert!(!exists(&disk, "tmp/qa-2"), "{secret}, late {late}");
        }
    }
}

#[test]
fn a_package_does_not_excuse_files_inside_a_clones_credentials_folder() {
    let mut data = reading(json!({}));
    for (entry, package) in [
        ("inside", "src/credentials/node_modules/saved"),
        ("beside", "node_modules/saved"),
    ] {
        scratch(&mut data, entry);
        let package = format!("tmp/{entry}/repo/{package}");
        for (rel, text) in [
            ("package.json", r#"{"name":"saved"}"#),
            ("session.json", "x"),
            ("credentials/defaults.json", "x"),
        ] {
            data.files
                .insert(format!("{package}/{rel}").into(), text.into());
        }
    }
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&data).unwrap();
    assert!(exists(
        &disk,
        "tmp/inside/repo/src/credentials/node_modules/saved/session.json"
    ));
    assert_eq!(kept_for(&disk, "credential_name"), 1);
    // The package's own credentials folder is accounted for by its manifest.
    assert!(!exists(&disk, "tmp/beside"));
}

#[cfg(unix)]
#[test]
fn links_named_like_credential_source_keep_a_scratch_clone() {
    // Links carry the real time, so the synthetic clock runs well past it.
    let mut data = reading(json!({"now":2_100_000_000}));
    data.files
        .insert("home/.ssh/config".into(), "synthetic".into());
    let mut disk = DiskCleanup::new().unwrap();
    for (entry, at, target) in [
        ("folder", "src/credentials/local.rs", "../token.ts"),
        ("file", "lib/credentials.py", "../src/token.ts"),
        ("private", "ssh", "../../../home/.ssh"),
        ("ordinary", "src/alias.ts", "token.ts"),
    ] {
        scratch(&mut data, entry);
        let path = disk.root().join(format!("tmp/{entry}/repo/{at}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
    }
    disk.check(&data).unwrap();
    for kept in ["folder", "file", "private"] {
        let source = format!("tmp/{kept}/repo/src/token.ts");
        assert!(exists(&disk, &source), "{kept}");
    }
    assert_eq!(kept_for(&disk, "credential_name"), 3);
    assert!(!exists(&disk, "tmp/ordinary"));
    assert!(exists(&disk, "home/.ssh/config"));
}

#[test]
fn a_scratch_clone_goes_once_no_worktree_or_process_needs_it() {
    let mut data = reading(json!({"files":{
        "workspace/elsewhere/.git":"worktree",
        "tmp/qa-1/repo/.git/worktrees/elsewhere/gitdir":
            "../../../../../../workspace/elsewhere/.git\n"
    }}));
    scratch(&mut data, "qa-1");
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&data).unwrap();
    assert_eq!(kept_for(&disk, "linked_worktree"), 1);
    fs::remove_dir_all(disk.root().join("workspace/elsewhere")).unwrap();
    data.now += 1800;
    disk.check_with_refresh(&data, |live| {
        let open = "tmp/qa-1/repo/src/token.ts";
        live.held.as_mut().unwrap().insert(open.into());
    })
    .unwrap();
    assert_eq!(kept_for(&disk, "in_use"), 1);
    assert!(exists(&disk, "tmp/qa-1/repo/src/token.ts"));
    data.now += 1800;
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "tmp/qa-1"));
}

#[test]
fn edits_after_the_verdict_keep_a_finished_checkouts_cache() {
    let cache = format!("{APP}/node_modules/lib/index.js");
    for (case, stays) in [
        ("untracked", true),
        ("ignored", true),
        ("edited", true),
        ("deleted", true),
        ("tracked output", true),
        ("new output", false),
        ("clean", false),
    ] {
        let mut data = finished_checkout("checkout");
        let mut disk = DiskCleanup::new().unwrap();
        let app = disk.root().join(APP);
        disk.check_with_refresh(&data, |_| match case {
            "untracked" => put(&app, "notes.txt", "draft"),
            "ignored" => put(&app, ".env", "LOCAL=synthetic"),
            // The same length as before, so size alone cannot tell.
            "edited" => put(&app, "src/main.rs", "edited"),
            "deleted" => fs::remove_file(app.join("src/main.rs")).unwrap(),
            "tracked output" => put(&app, "build/kept.js", "edited"),
            "new output" => put(&app, "dist/bundle.js", "output"),
            _ => {}
        })
        .unwrap();
        assert_eq!(exists(&disk, &cache), stays, "{case}, late");
        // The next pass meets the edit while planning.
        data.now += 1800;
        assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Low));
        assert_eq!(exists(&disk, &cache), stays, "{case}, planned");
        if stays {
            assert_eq!(kept_for(&disk, "unsaved_work"), 1, "{case}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_cache_git_would_still_show_stays() -> std::io::Result<()> {
    let target = format!("{APP}/target");
    for (ignore, stays) in [("target/\n", false), ("target/debug/\n", true)] {
        let mut data = reading(json!({
            "worktrees":[{"path":"tasks/done/app","owner":"bot:qa","task_status":"done"}],
            "tracked":[format!("{APP}/.gitignore")],
            "published":[APP]
        }));
        for (rel, text) in [
            (".gitignore", ignore),
            (
                "target/CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55",
            ),
            ("target/debug/out", "bytes"),
        ] {
            data.files
                .insert(format!("{APP}/{rel}").into(), text.into());
        }
        let mut disk = DiskCleanup::with_checkouts(&data, &[APP])?;
        disk.check(&data)?;
        assert_eq!(exists(&disk, &target), stays, "{ignore}");
        assert_eq!(kept_for(&disk, "unsaved_work"), u64::from(stays));
        assert!(exists(&disk, &format!("{APP}/.git/index")));
    }
    Ok(())
}

#[test]
fn a_linked_checkout_with_git_underway_or_no_repository_keeps_its_cache() {
    let own = "workspace/repos/app/.git/worktrees/app";
    let cache = format!("{APP}/node_modules/lib/index.js");
    let relative = "gitdir: ../../../repos/app/.git/worktrees/app\n";
    for (pointer, marker, stays) in [
        (relative, Some("worktrees/app/index.lock"), true),
        (relative, Some("worktrees/app/locked"), true),
        (relative, Some("worktrees/app/rebase-merge"), true),
        (relative, Some("packed-refs.lock"), true),
        ("gitdir: ../../../repos/gone/.git\n", None, true),
        ("gitdir: ../../../../../outside/.git\n", None, true),
        ("gitdir:\n", None, true),
        (relative, None, false),
        // Git itself records the full path.
        ("absolute", None, false),
    ] {
        let mut disk = DiskCleanup::new().unwrap();
        let root = disk.root().to_owned();
        let mut data = if pointer == "absolute" {
            finished_checkout(&format!("gitdir: {}\n", root.join(own).display()))
        } else {
            finished_checkout(pointer)
        };
        for (path, text) in [
            (format!("{own}/HEAD"), "synthetic"),
            (format!("{own}/commondir"), "../..\n"),
            ("workspace/repos/app/.git/HEAD".into(), "synthetic"),
        ] {
            data.files.insert(path.into(), text.into());
        }
        disk.check_with_refresh(&data, |_| {
            if let Some(marker) = marker {
                put(&root.join("workspace/repos/app/.git"), marker, "");
            }
        })
        .unwrap();
        assert_eq!(exists(&disk, &cache), stays, "{pointer} {marker:?}, late");
        data.now += 1800;
        disk.check(&data).unwrap();
        assert_eq!(exists(&disk, &cache), stays, "{pointer} {marker:?}");
    }
}

#[test]
fn a_base_clone_being_fetched_is_not_pruned_until_the_fetch_ends() {
    let mut data = reading(json!({"files":{
        "workspace/repos/app/.git/tico-managed":"",
        "workspace/repos/lib/.git/tico-managed":""
    },"git_reclaimed":{"workspace/repos/app":1,"workspace/repos/lib":2}}));
    let app = || Request::WorktreePrune("workspace/repos/app".into());
    let lib = || Request::WorktreePrune("workspace/repos/lib".into());
    let mut disk = DiskCleanup::new().unwrap();
    let fetches = disk.fetches();
    let mut fetch = None;
    disk.check_with_refresh(&data, |_| {
        fetch = fetches.try_hold("workspace/repos/app");
    })
    .unwrap();
    assert!(fetch.is_some());
    assert_eq!(disk.requests, [lib()]);
    assert_eq!(disk.report().unwrap()["freed_bytes"], 2);
    drop(fetch);

    // A Git process that never took the register still leaves its own lock.
    let refs = "workspace/repos/app/.git/refs/remotes/origin/main.lock";
    put(disk.root(), refs, "");
    data.now += 1800;
    disk.check(&data).unwrap();
    assert_eq!(disk.requests, [lib()]);

    fs::remove_file(disk.root().join(refs)).unwrap();
    data.now += 1800;
    disk.check(&data).unwrap();
    assert_eq!(disk.requests, [app(), lib()]);
    assert!(fetches.try_hold("workspace/repos/app").is_some());
}
