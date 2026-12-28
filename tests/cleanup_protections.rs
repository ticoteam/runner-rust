//! What a low-disk pass must leave alone, and what those rules must not keep.
//! Every path, mount row, open file and publication verdict is synthetic.
use runner_rust::disk_cleanup::{DiskCleanup, Snapshot, Sweep};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::PathBuf};

const GIB: u64 = 1 << 30;
const NOW: u64 = 1_800_000_000;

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

/// How many entries the last report kept for this cause.
fn kept_for(disk: &DiskCleanup, cause: &str) -> u64 {
    let report = disk.report().unwrap();
    let rows = report["blocked"].as_array().cloned().unwrap_or_default();
    rows.iter()
        .filter(|row| row["cause"] == cause)
        .map(|row| row["count"].as_u64().unwrap())
        .sum()
}

fn finished(task: &str) -> Value {
    json!({"path":format!("tasks/{task}/app"),"owner":"bot:qa","task_status":"done"})
}

#[cfg(unix)]
fn link(disk: &DiskCleanup, target: impl AsRef<std::path::Path>, at: &str) {
    let path = disk.root().join(at);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, path).unwrap();
}

#[cfg(unix)]
#[test]
fn caches_with_ordinary_links_go_and_their_targets_stay() {
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("node_modules/keep.js");
    fs::create_dir(outside.path().join("node_modules")).unwrap();
    fs::write(&sentinel, "original").unwrap();
    let mut disk = DiskCleanup::new().unwrap();
    let modules = "workspace/tasks/done/app/node_modules";
    link(&disk, "../lib/cli.js", &format!("{modules}/.bin/cli"));
    link(&disk, "../gone", &format!("{modules}/.bin/stale"));
    link(&disk, outside.path(), &format!("{modules}/.bin/outside"));
    // A cache or task folder that is itself a link is never entered.
    let linked_cache = "workspace/tasks/done/other/node_modules";
    link(&disk, outside.path().join("node_modules"), linked_cache);
    link(&disk, outside.path(), "workspace/tasks/linked");
    let data = reading(json!({
        "files":{(format!("{modules}/lib/cli.js")):"bytes"},
        "worktrees":[finished("done"), finished("linked")]
    }));
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Low));
    assert!(!exists(&disk, modules));
    assert!(exists(&disk, linked_cache));
    assert!(exists(&disk, "workspace/tasks/linked"));
    assert_eq!(fs::read(sentinel).unwrap(), b"original");
}

#[cfg(unix)]
#[test]
fn a_cache_or_link_replaced_after_planning_stays() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("sentinel"), "original").unwrap();
    let mut disk = DiskCleanup::new().unwrap();
    let modules = "workspace/tasks/done/app/node_modules";
    let member = "home/.cache/uv/pkg/link";
    link(&disk, "one", member);
    let data = reading(json!({
        "files":{(format!("{modules}/lib")):"bytes","home/.cache/uv/pkg/one":"bytes"},
        "worktrees":[finished("done")]
    }));
    let root = disk.root().to_owned();
    disk.check_with_refresh(&data, |_| {
        fs::rename(root.join(modules), root.join("moved")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join(modules)).unwrap();
        fs::remove_file(root.join(member)).unwrap();
        std::os::unix::fs::symlink("two", root.join(member)).unwrap();
    })
    .unwrap();
    assert!(exists(&disk, modules));
    assert!(exists(&disk, "home/.cache/uv/pkg/one"));
    assert_eq!(kept_for(&disk, "changed"), 2);
    assert_eq!(
        fs::read(outside.path().join("sentinel")).unwrap(),
        b"original"
    );
}

#[cfg(unix)]
#[test]
fn links_leading_to_private_or_runner_folders_keep_the_cache() {
    for (case, target) in [
        ("relative", "../../../.ssh"),
        ("other case", "../../../.SSH/config"),
        ("missing profile", "../../../.config/google-chrome/Default"),
        ("versioned name", "../../../.local/share/claude-1"),
        ("whole home", "../../.."),
        ("runner state", "../../../../workspace/state/browsers"),
        ("through another link", "../../../alias/config"),
        ("endless", "entry"),
    ] {
        let mut disk = DiskCleanup::new().unwrap();
        link(&disk, ".ssh", "home/alias");
        link(&disk, target, "home/.cache/uv/pkg/entry");
        link(&disk, "../../../notes", "home/.cache/pip/pkg/entry");
        let data = reading(json!({"files":{
            "home/.ssh/config":"synthetic","home/notes":"synthetic",
            "workspace/state/browsers/prefs":"synthetic",
            "home/.cache/uv/pkg/blob":"bytes","home/.cache/pip/pkg/blob":"bytes"
        },"keep":["workspace/state"]}));
        disk.check(&data).unwrap();
        assert!(exists(&disk, "home/.cache/uv/pkg/blob"), "{case}");
        assert_eq!(kept_for(&disk, "credential_name"), 1, "{case}");
        assert!(!exists(&disk, "home/.cache/pip"), "{case}");
        for safe in ["home/.ssh/config", "home/notes", "workspace/state/browsers"] {
            assert!(exists(&disk, safe), "{case}: {safe}");
        }
    }
    // The absolute spelling of the same place.
    let mut disk = DiskCleanup::new().unwrap();
    let private = disk.root().join("home/.ssh");
    link(&disk, private, "home/.cache/uv/pkg/entry");
    let data = reading(json!({"files":{"home/.cache/uv/pkg/blob":"bytes"}}));
    disk.check(&data).unwrap();
    assert!(exists(&disk, "home/.cache/uv/pkg/blob"));
}

#[test]
fn runner_state_inside_a_candidate_keeps_it_in_any_case() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "home/.cache/pip/http/profile/data":"x","home/.cache/uv/blob":"x",
        "tmp/Runner/heartbeat":"x","tmp/runner-old/log":"x"
    },"keep":["home/.cache/pip/http/profile","tmp/x/../runner"]}));
    disk.check(&data).unwrap();
    assert!(exists(&disk, "home/.cache/pip/http/profile/data"));
    assert!(exists(&disk, "tmp/Runner/heartbeat"));
    assert_eq!(kept_for(&disk, "protected"), 2);
    assert!(!exists(&disk, "home/.cache/uv"));
    assert!(!exists(&disk, "tmp/runner-old"));
}

#[test]
fn package_files_named_for_tokens_go_and_sign_ins_beside_them_stay() {
    let blocked = |disk: &DiskCleanup| disk.report().map(|report| report["blocked"].clone());
    let app = "workspace/tasks/done/app";
    let modules = format!("{app}/node_modules");
    let venv = format!("{app}/.venv");
    let uv = "home/.cache/uv".to_owned();
    let pip = "home/.cache/pip".to_owned();
    let crates = "home/.cargo/registry/src".to_owned();
    let base = json!({"files":{
        (format!("{modules}/postcss/lib/tokenize.js")):"x",
        (format!("{modules}/@demo/parser/tokens.key")):"x",
        (format!("{venv}/pyvenv.cfg")):"x",
        (format!("{venv}/lib/site-packages/certifi/cacert.pem")):"x",
        (format!("{uv}/archive-v0/abc/certifi/cacert.pem")):"x",
        (format!("{pip}/wheels/tiktoken-1.whl")):"x",
        (format!("{crates}/index/cssparser-1/src/tokenizer.rs")):"x"
    },"worktrees":[finished("done")]});
    let trees = [&modules, &venv, &uv, &pip, &crates];
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&reading(base.clone())).unwrap();
    for tree in trees {
        assert!(!exists(&disk, tree), "{tree} blocked={:?}", blocked(&disk));
    }
    for (tree, member) in [
        (&modules, "server.pem"),
        (&modules, "pkg/Cookies"),
        (&venv, "lib/site-packages/pkg/auth.json"),
        (&uv, "archive-v0/token.txt"),
        (&uv, "archive-v0/abc/pkg/credentials.json"),
        (&pip, "wheels/credentials.zip"),
        (&pip, "wheels/token.json"),
        (&crates, "index/crate-1/id_ed25519"),
    ] {
        let mut data = reading(base.clone());
        let secret = format!("{tree}/{member}");
        data.files.insert(secret.clone().into(), "synthetic".into());
        let mut disk = DiskCleanup::new().unwrap();
        disk.check(&data).unwrap();
        assert!(exists(&disk, &secret), "{secret}");
        assert_eq!(kept_for(&disk, "credential_name"), 1, "{secret}");
        for other in trees.into_iter().filter(|other| *other != tree) {
            assert!(
                !exists(&disk, other),
                "{secret}: {other} blocked={:?}",
                blocked(&disk)
            );
        }
    }
}

#[test]
fn installed_package_folders_named_like_sign_ins_do_not_keep_temp_trees() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "tmp/npm/node_modules/undici/package.json":r#"{"name":"undici"}"#,
        "tmp/npm/node_modules/undici/lib/cookies/index.js":"x",
        "tmp/npm/node_modules/@demo/sdk/package.json":r#"{"name":"@demo/sdk"}"#,
        "tmp/npm/node_modules/@demo/sdk/credentials/defaults.json":"x",
        "tmp/venv/site-packages/web/cookies/jar.py":"x",
        "tmp/venv/site-packages/web-1.dist-info/RECORD":"web/cookies/jar.py,,\n",
        "tmp/unlisted/site-packages/web/cookies/jar.py":"x",
        "tmp/unlisted/site-packages/web-1.dist-info/RECORD":"web/other.py,,\n",
        "tmp/loose/cookies/jar":"x",
        "tmp/added/site-packages/web/credentials/sample.json":"x",
        "tmp/added/site-packages/web/credentials/mine.json":"x",
        "tmp/added/site-packages/web-1.dist-info/RECORD":"web/credentials/sample.json,,\n"
    }}));
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "tmp/npm"));
    assert!(!exists(&disk, "tmp/venv"));
    for kept in ["unlisted", "loose", "added"] {
        assert!(exists(&disk, &format!("tmp/{kept}")), "{kept}");
    }
    assert_eq!(kept_for(&disk, "credential_name"), 3);
}

fn mount_row(at: &str) -> String {
    format!("36 29 8:1 /src {at} rw,relatime shared:1 - ext4 /dev/fake rw\n")
}

#[test]
fn mount_table_keeps_only_trees_with_a_mount_inside() {
    let files = json!({
        "tmp/bound/inner/x":"x","tmp/bound0/inner/x":"x","tmp/t 2/inner/x":"x",
        "home/.cache/pip/x":"x","workspace/tasks/done/app/node_modules/x":"x"
    });
    let mut data = reading(json!({"files":files,"worktrees":[finished("done")],
        "volumes":{"tmp":{"device":0,"before":1,"after":1}}}));
    data.mount_table = Some(
        [
            "/",
            "/workspace",
            "/tmp",
            "/tmp/bound/inner",
            "/tmp/t\\0402/inner",
        ]
        .map(mount_row)
        .concat(),
    );
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&data).unwrap();
    assert!(exists(&disk, "tmp/bound/inner/x"));
    assert!(exists(&disk, "tmp/t 2/inner/x"));
    assert_eq!(kept_for(&disk, "mounted"), 2);
    for gone in [
        "tmp/bound0",
        "home/.cache/pip",
        "workspace/tasks/done/app/node_modules",
    ] {
        assert!(!exists(&disk, gone), "{gone}");
    }
}

#[test]
fn damaged_unplaced_or_late_mounts_keep_the_tree() {
    let data = reading(json!({"files":{
        "tmp/old/x":"x","home/.cache/pip/x":"x",
        "workspace/tasks/done/app/node_modules/x":"x"
    },"worktrees":[finished("done")]}));
    let all = [
        "tmp/old/x",
        "home/.cache/pip/x",
        "workspace/tasks/done/app/node_modules/x",
    ];
    for late in [false, true] {
        let damaged = Some(mount_row("/") + "36 29 8:1");
        let mut input = data.clone();
        if !late {
            input.mount_table.clone_from(&damaged);
        }
        let mut disk = DiskCleanup::new().unwrap();
        disk.check_with_refresh(&input, |live| {
            if late {
                live.mount_table = damaged;
            }
        })
        .unwrap();
        assert!(all.iter().all(|path| exists(&disk, path)), "late {late}");
        assert_eq!(kept_for(&disk, "unreadable"), 3);
        assert_eq!(disk.report().unwrap()["freed_bytes"], 0);
    }
    // A separate temp mount with no volume reading could be any device.
    let mut disk = DiskCleanup::new().unwrap();
    disk.check_with_refresh(&data, |live| {
        live.mounts.insert("tmp".into());
        live.mounts.insert("home/.cache/pip/x".into());
    })
    .unwrap();
    assert!(exists(&disk, all[0]) && exists(&disk, all[1]));
    assert!(!exists(&disk, all[2]));
    assert_eq!(kept_for(&disk, "mounted"), 2);
}

#[test]
fn a_process_in_the_checkout_keeps_its_cache_but_one_in_a_shared_parent_does_not() {
    let cache = "workspace/tasks/done/app/node_modules/x";
    let departed = "workspace/bot-old.data/x";
    for (open, cache_stays, departed_stays) in [
        (cache, true, false),
        ("workspace/tasks/done/app", true, false),
        ("workspace/tasks/done/notes.txt", false, false),
        ("workspace/bot-old.data", false, true),
        ("workspace/tasks", false, false),
        ("workspace", false, false),
    ] {
        for late in [false, true] {
            let mut data = reading(json!({"files":{(cache):"x",(departed):"x"},
                "worktrees":[finished("done")]}));
            if !late {
                data.held = Some(BTreeSet::from([PathBuf::from(open)]));
            }
            let mut disk = DiskCleanup::new().unwrap();
            disk.check_with_refresh(&data, |live| {
                live.held = Some(BTreeSet::from([PathBuf::from(open)]));
            })
            .unwrap();
            assert_eq!(exists(&disk, cache), cache_stays, "{open}, late {late}");
            assert_eq!(exists(&disk, departed), departed_stays, "{open}");
        }
    }
}

#[test]
fn published_checkouts_leave_a_mixed_folder_and_what_needs_them_stays() {
    let mut data = reading(json!({"files":{
        "workspace/bot-mixed.data/busy/draft":"unsaved",
        "workspace/bot-nested.data/app/draft":"unsaved",
        "workspace/bot-bare.data/only.git/HEAD":"x",
        "workspace/bot-bare.data/only.git/objects/x":"x",
        "workspace/bot-bare.data/only.git/refs/x":"x",
        "workspace/bot-secret.data/auth.json":"synthetic",
        "workspace/bot-borrow.data/busy/.git/objects/info/alternates":"../../../done/.git/objects",
        "workspace/bot-state.data/runner/lock":"x"
    },"keep":["workspace/bot-state.data/runner"]}));
    for (repo, published) in [
        ("bot-mixed.data/done", true),
        ("bot-mixed.data/busy", false),
        ("bot-nested.data/app", false),
        ("bot-nested.data/app/libs/sub", true),
        ("bot-nested.data/beside", true),
        ("bot-bare.data/done", true),
        ("bot-secret.data/repo", true),
        ("bot-borrow.data/busy", false),
        ("bot-borrow.data/done", true),
        ("bot-state.data/repo", true),
    ] {
        let repo = format!("workspace/{repo}");
        data.files
            .insert(format!("{repo}/.git/HEAD").into(), "synthetic".into());
        data.files
            .insert(format!("{repo}/main.rs").into(), "source".into());
        if published {
            data.published.insert(repo.into());
        }
    }
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&data).unwrap();
    for gone in [
        "bot-mixed.data/done",
        "bot-nested.data/beside",
        "bot-bare.data/done",
        "bot-secret.data/repo",
    ] {
        assert!(!exists(&disk, &format!("workspace/{gone}")), "{gone}");
    }
    for kept in [
        "bot-mixed.data/busy/draft",
        "bot-nested.data/app/draft",
        "bot-nested.data/app/libs/sub/main.rs",
        "bot-bare.data/only.git/HEAD",
        "bot-secret.data/auth.json",
        "bot-borrow.data/busy/main.rs",
        "bot-borrow.data/done/main.rs",
        "bot-state.data/repo/main.rs",
        "bot-state.data/runner/lock",
    ] {
        assert!(exists(&disk, &format!("workspace/{kept}")), "{kept}");
    }
    let report = disk.report().unwrap();
    assert_eq!(report["classes"][0]["kind"], "orphaned_bot_data");
    assert_eq!(report["classes"][0]["count"], 4);
    for (cause, count) in [
        ("unsaved_work", 3),
        ("git_checkout", 1),
        ("credential_name", 1),
        ("protected", 1),
    ] {
        assert_eq!(kept_for(&disk, cause), count, "{cause}");
    }
}

#[test]
fn a_planned_checkout_stays_when_its_bot_returns_or_it_stops_being_one() {
    for event in ["returned", "opened", "locked", "unmarked", "none"] {
        let mut disk = DiskCleanup::new().unwrap();
        let data = reading(json!({"files":{
            "workspace/bot-qa.data/done/.git/HEAD":"synthetic",
            "workspace/bot-qa.data/done/main.rs":"source",
            "workspace/bot-qa.data/busy/.git/HEAD":"synthetic"
        },"published":["workspace/bot-qa.data/done"]}));
        let git = disk.root().join("workspace/bot-qa.data/done/.git");
        disk.check_with_refresh(&data, |live| match event {
            "returned" => {
                live.assigned.as_mut().unwrap().insert("bot-qa".into());
            }
            // Something open beside the checkout still means the bot is here.
            "opened" => {
                let log = "workspace/bot-qa.data/server.log";
                live.held.as_mut().unwrap().insert(log.into());
            }
            "locked" => {
                fs::File::create_new(git.join("index.lock")).unwrap();
            }
            "unmarked" => fs::remove_dir_all(&git).unwrap(),
            _ => {}
        })
        .unwrap();
        let stays = exists(&disk, "workspace/bot-qa.data/done/main.rs");
        assert_eq!(stays, event != "none", "{event}");
        assert!(exists(&disk, "workspace/bot-qa.data/busy/.git/HEAD"));
    }
}

#[test]
fn tracked_credential_source_does_not_keep_a_published_checkout() {
    let mut data = reading(json!({}));
    for bot in ["clean", "added"] {
        let repo = format!("workspace/bot-{bot}.data/repo");
        for source in ["src/credentials/mod.rs", "src/token.ts"] {
            let path = format!("{repo}/{source}");
            data.tracked.insert(path.clone().into());
            data.files.insert(path.into(), "source".into());
        }
        for other in [".git/refs/heads/token-work", "node_modules/pkg/tokens.js"] {
            data.files
                .insert(format!("{repo}/{other}").into(), "x".into());
        }
        data.published.insert(repo.into());
    }
    let secret = "workspace/bot-added.data/repo/src/credentials/local.json";
    data.files.insert(secret.into(), "synthetic".into());
    let secret = "workspace/bot-added.data/repo/credentials.json";
    data.files.insert(secret.into(), "synthetic".into());
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "workspace/bot-clean.data"));
    assert!(exists(&disk, secret));
    assert_eq!(kept_for(&disk, "credential_name"), 1);
}

#[cfg(unix)]
#[test]
fn a_folder_can_finish_after_an_earlier_pass_took_its_checkout() -> std::io::Result<()> {
    use std::time::{Duration, UNIX_EPOCH};

    let repo = "workspace/bot-qa.data/repo";
    let mut data = reading(json!({"files":{
        "workspace/bot-qa.data/repo/main.rs":"source",
        "workspace/bot-qa.data/auth.json":"synthetic",
        "workspace/bot-qa.data/output":"bytes"
    },"tracked":["workspace/bot-qa.data/repo/main.rs"],"published":[repo]}));
    let mut disk = DiskCleanup::with_checkouts(&data, &[repo])?;
    let folder = disk.root().join("workspace/bot-qa.data");
    disk.check(&data)?;
    assert!(!folder.join("repo").exists());
    assert!(folder.join("auth.json").exists() && folder.join("output").exists());
    fs::remove_file(folder.join("auth.json"))?;
    let old = UNIX_EPOCH + Duration::from_secs(NOW - 2 * 86400);
    fs::File::open(&folder)?.set_modified(old)?;
    data.now += 1800;
    disk.check(&data)?;
    assert!(!folder.exists());
    Ok(())
}
