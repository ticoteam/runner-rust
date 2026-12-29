use runner_rust::disk_cleanup::{DiskCleanup, Snapshot, Sweep};
use serde_json::{Value, json};
use std::{
    fs,
    time::{Duration, UNIX_EPOCH},
};

const GIB: u64 = 1 << 30;
#[cfg(unix)]
const DAY: u64 = 86_400;
const NOW: u64 = 1_750_000_000;

fn reading(extra: Value) -> Snapshot {
    let mut base = json!({
        "total_bytes": 100 * GIB,
        "free_bytes": 20 * GIB,
        "now": NOW,
        "held": [],
        "assigned": [],
    });
    let Value::Object(fields) = extra else {
        panic!("fixture overrides must be an object");
    };
    base.as_object_mut().unwrap().extend(fields);
    Snapshot::from_fixture(&base).unwrap()
}

fn exists(disk: &DiskCleanup, rel: &str) -> bool {
    disk.root().join(rel).symlink_metadata().is_ok()
}

#[test]
fn old_unheld_temp_entries_and_scratch_clones_go_while_reserved_held_and_fresh_stay() {
    let base_files = json!({
        "tmp/old-build/out.bin": "x".repeat(4096),
        "tmp/old-file.log": "old log line",
        "tmp/clone/.git/HEAD": "ref: refs/heads/main\n",
        "tmp/work/repo/.git": "gitdir: /elsewhere\n",
        "tmp/fresh/out.bin": "fresh bytes",
        "tmp/held-old/log.txt": "held bytes",
        "tmp/tico-trust-1/x.gitconfig": "[safe]\n",
    });

    // When open files cannot be read (held = None), nothing in tmp is removed.
    let mut blind = DiskCleanup::new().unwrap();
    let blind_snap = reading(json!({
        "free_bytes": 25 * GIB,
        "files": base_files.clone(),
        "held": null,
    }));
    assert_eq!(blind.check(&blind_snap).unwrap(), Some(Sweep::Daily));
    for kept in [
        "tmp/old-build",
        "tmp/old-file.log",
        "tmp/clone",
        "tmp/work",
        "tmp/fresh",
        "tmp/held-old",
        "tmp/tico-trust-1",
    ] {
        assert!(exists(&blind, kept), "blind sweep removed {kept}");
    }

    // With held inventory present, old unheld temp entries and scratch clones go,
    // while fresh, held, and reserved tico-trust-* entries stay.
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({
        "free_bytes": 50 * GIB,
        "files": base_files,
        "held": ["tmp/held-old/log.txt"],
    }));
    // First check seeds files under Sweep::Generated without touching tmp.
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    fs::File::open(disk.root().join("tmp/fresh/out.bin"))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(NOW - 3600))
        .unwrap();

    data.free_bytes = 25 * GIB;
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Daily));
    for gone in ["tmp/old-build", "tmp/old-file.log", "tmp/clone", "tmp/work"] {
        assert!(!exists(&disk, gone), "expected {gone} to be removed");
    }
    for kept in [
        "tmp/fresh/out.bin",
        "tmp/held-old/log.txt",
        "tmp/tico-trust-1/x.gitconfig",
    ] {
        assert!(exists(&disk, kept), "expected {kept} to stay");
    }
    let report = disk.report().unwrap();
    assert!(report["freed_bytes"].as_u64().unwrap() > 0, "{report}");
}

#[cfg(unix)]
#[test]
fn size_and_scan_stay_on_workspace_volume_skip_symlinks_and_reject_live_fifos() {
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({
        "free_bytes": 50 * GIB,
        "files": {
            "workspace/sessions/bot-qa/t1/big.bin": "a".repeat(8192),
            "workspace/sessions/bot-qa/t2/big.bin": "b".repeat(8192),
            "tmp/other-vol/big.bin": "c".repeat(8192),
        },
        "published": [
            "workspace/sessions/bot-qa/t1",
            "workspace/sessions/bot-qa/t2",
        ],
        "sessions": [
            {"bot": "qa", "task": "t1", "closed": true, "idle_seconds": DAY * 2},
            {"bot": "qa", "task": "t2", "closed": true, "idle_seconds": DAY * 2},
        ],
        "volumes": {
            "tmp": {"device": 2, "before": 500, "after": 500},
        },
    }));
    // Seed files first without sweeping sessions or tmp.
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));

    // A symlink at the top of tmp pointing into a session folder is never followed.
    std::os::unix::fs::symlink(
        disk.root().join("workspace/sessions/bot-qa/t1"),
        disk.root().join("tmp/link"),
    )
    .unwrap();

    // A live FIFO inside t1 keeps the entire t1 tree as live_file.
    let fifo = disk.root().join("workspace/sessions/bot-qa/t1/live.sock");
    let c_fifo = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);

    data.free_bytes = 5 * GIB;
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Low));
    assert!(exists(&disk, "workspace/sessions/bot-qa/t1/big.bin"));
    assert!(exists(&disk, "tmp/link"));
    assert!(exists(&disk, "tmp/other-vol/big.bin"));
    assert!(!exists(&disk, "workspace/sessions/bot-qa/t2"));

    let report = disk.report().unwrap();
    assert!(report["freed_bytes"].as_u64().unwrap() >= 4096, "{report}");
    let blocked = report["blocked"].as_array().unwrap();
    assert!(
        blocked.iter().any(|row| row["cause"] == "live_file"),
        "{report}"
    );
    assert!(
        blocked.iter().any(|row| row["cause"] == "mounted"),
        "{report}"
    );
}

#[cfg(unix)]
#[test]
fn migrated_project_only_loses_old_unshared_untracked_private_generated_folders() {
    let project = "workspace/bot-qa.data/task/head";
    let deps = format!("{project}/node_modules");
    let build = format!("{project}/.next");
    let mut data = reading(json!({
        "free_bytes": 50 * GIB,
        "files": {
            format!("{project}/.gitignore"): "node_modules/\n.next/\n",
            format!("{project}/package.json"): r#"{"name":"demo"}"#,
            format!("{project}/package-lock.json"): r#"{"lockfileVersion":3}"#,
            format!("{deps}/.package-lock.json"): "x".repeat(4096),
            format!("{build}/BUILD_ID"): "build-id-1234567",
            format!("{build}/build-manifest.json"): "y".repeat(4096),
        },
        "tracked": [
            format!("{project}/.gitignore"),
            format!("{project}/package.json"),
            format!("{project}/package-lock.json"),
        ],
        "published": [project],
        "assigned": ["bot-qa", "bot-active"],
    }));

    let mut disk = DiskCleanup::with_checkouts(&data, &[project]).unwrap();
    // While assigned, nothing is removed; generated schedule records NOW.
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert!(exists(&disk, &deps) && exists(&disk, &build));

    // Mark .next as recent and drop bot-qa from assignments: losing an assignment
    // resets the generated cooldown immediately, but recent .next still stays.
    fs::File::open(disk.root().join(format!("{build}/BUILD_ID")))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(NOW - 3600))
        .unwrap();
    // Another active bot symlinks node_modules: shared dependencies must stay.
    let other = disk.root().join("workspace/bot-active.data");
    fs::create_dir_all(&other).unwrap();
    std::os::unix::fs::symlink(disk.root().join(&deps), other.join("node_modules")).unwrap();

    data.assigned = Some(["bot-active".to_owned()].into());
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert!(exists(&disk, &deps) && exists(&disk, &build));

    // Age .next past 24h, but hold the project directory: held folder stays.
    fs::File::open(disk.root().join(format!("{build}/BUILD_ID")))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(NOW - 2 * DAY))
        .unwrap();
    data.held = Some([project.into()].into());
    disk.woke();
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert!(exists(&disk, &build));

    // Release hold, but bot-qa returns between planning and removal: stays.
    data.held = Some(Default::default());
    disk.woke();
    assert_eq!(
        disk.check_with_refresh(&data, |live| {
            live.assigned = Some(["bot-qa".to_owned(), "bot-active".to_owned()].into());
        })
        .unwrap(),
        Some(Sweep::Generated)
    );
    assert!(exists(&disk, &build));

    // Clean pass: unshared old .next is removed, while package.json and shared node_modules stay.
    disk.woke();
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert!(exists(&disk, &format!("{project}/package.json")));
    assert!(exists(&disk, &deps));
    assert!(!exists(&disk, &build));
    assert!(disk.report().unwrap()["freed_bytes"].as_u64().unwrap() > 0);

    // Repeating the pass is a clean no-op for the already removed folder.
    disk.woke();
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert!(exists(&disk, &format!("{project}/package.json")));
    assert!(exists(&disk, &deps));
}
