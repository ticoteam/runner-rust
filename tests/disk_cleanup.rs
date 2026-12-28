//! Exercise cleanup using private temporary trees, deterministic readings and fake providers.
use runner_rust::disk_cleanup::{
    DiskCleanup, Request, Snapshot, Sweep, low_mark, sweep_mark, without_details,
};
use serde_json::{Value, json};
use std::fs;

const GIB: u64 = 1 << 30;
const DAY: u64 = 86400;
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

#[test]
fn rates_are_independent_and_empty_sweeps_preserve_readiness() {
    for (capacity, threshold) in [(20, 5), (50, 10), (100, 15), (1000, 40)] {
        assert_eq!(low_mark(capacity * GIB), threshold * GIB);
    }
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({}));
    data.free_bytes = sweep_mark(data.total_bytes);
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert_eq!(disk.check(&data).unwrap(), None);
    data.free_bytes = low_mark(data.total_bytes);
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Daily));
    assert!(disk.report().is_none());
    data.free_bytes -= 1;
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Low));
    let report = disk.report().unwrap();
    assert_eq!(report["still_low"], true);
    assert_eq!(report["at"], "2027-01-15T08:00:00+00:00");
    data.now += 1799;
    assert_eq!(disk.check(&data).unwrap(), None);
    data.now += 1;
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Low));
    let last = disk.report();
    data.free_bytes += 1;
    assert_eq!(disk.check(&data).unwrap(), None);
    data.now = NOW + DAY;
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Daily));
    assert_eq!(disk.report(), last);
}

#[test]
fn fixture_paths_cannot_escape_or_seed_twice() {
    for path in [
        "../tmp/escape",
        "/tmp/escape",
        "home/../tmp/bad",
        "unmanaged/file",
        "tmp",
    ] {
        let invalid = json!({"total_bytes":99,"files":{(path):"sample"}});
        assert!(Snapshot::from_fixture(&invalid).is_err());
    }
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({"files":{"tmp/old/x":"x"}}));
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "tmp/old"));
    data.free_bytes = 50 * GIB;
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "tmp/old"));
}

#[test]
fn daily_respects_allowlist_and_newest_descendant_then_low_shortens_cutoff() {
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({
        "free_bytes":20*GIB,
        "files":{
            "tmp/old": "gone",
            "tmp/scratch/.git/HEAD":"fake",
            "tmp/scratch/src/credentials.rs":"fixture",
            "tmp/recent/bytes":"six hours",
            "tmp/.system":"keep",
            "tmp/tico-turn-screen-state":"keep",
            "home/.cache/pip/body":"cache",
            "home/.cargo/bin/example":"keep",
            "home/.cache/ms-playwright/browser":"keep",
            "workspace/emp-moved.data/old":"gone",
            "workspace/bot-still.data/current":"keep",
            "workspace/tasks/t/node_modules/files":"keep until low"
        },
        "assigned":["bot-still"],
        "worktrees":[{"path":"tasks/t/r","task_status":"done","owner":"bot:a"}]
    }));
    data.free_bytes = 50 * GIB;
    disk.check(&data).unwrap();
    let file = fs::File::open(disk.root().join("tmp/recent/bytes")).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(NOW - 21600))
        .unwrap();
    drop(file);
    data.free_bytes = 20 * GIB;
    disk.check(&data).unwrap();
    for gone in [
        "tmp/old",
        "tmp/scratch",
        "home/.cache/pip",
        "workspace/emp-moved.data",
    ] {
        assert!(!exists(&disk, gone), "{gone}");
    }
    for kept in [
        "tmp/recent",
        "tmp/.system",
        "tmp/tico-turn-screen-state",
        "home/.cargo/bin/example",
        "home/.cache/ms-playwright",
        "workspace/bot-still.data",
        "workspace/tasks/t/node_modules",
    ] {
        assert!(exists(&disk, kept), "{kept}");
    }
    data.free_bytes = GIB;
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "tmp/recent"));
    assert!(!exists(&disk, "workspace/tasks/t/node_modules"));
}

#[test]
fn task_links_require_consensus_and_clean_checkout_and_retry_only_requested_links() {
    let mut disk = DiskCleanup::new().unwrap();
    let mut rows = vec![];
    let mut files = json!({});
    for name in [
        "closed", "givenup", "person", "open", "busy", "locked", "tracked", "dirty", "new",
        "unknown",
    ] {
        files[format!("workspace/tasks/{name}/repo/node_modules/x")] = json!("bytes");
        if name != "unknown" {
            rows.push(json!({"id":name,"task_id":name,"owner":"bot:a","path":format!("tasks/{name}/repo"),
                "task_status":"done","detail_json":{"cleanup_requested":name=="closed" || name=="givenup" || name=="dirty",
                    "cleanup_gave_up":name=="givenup"}}));
        }
    }
    rows.push(json!({"path":"tasks/person/other","owner":"person","task_status":"done"}));
    rows.push(
        json!({"path":"tasks/open/other","owner":"bot:b","state":"removed","task_status":"doing"}),
    );
    rows.push(json!({"path":"tasks/locked/other","owner":"bot:b","task_status":"closed"}));
    for name in ["closed", "tracked", "dirty"] {
        files[format!("workspace/tasks/{name}/repo/.git")] = json!("checkout");
    }
    let data = reading(json!({"files":files,"worktrees":rows,"busy_tasks":["busy"],
        "locked":["workspace/tasks/locked/other"],"queued_links":["dirty"],
        "published":["workspace/tasks/closed/repo","workspace/tasks/tracked/repo"],
        "tracked":["workspace/tasks/tracked/repo/node_modules/x"]}));
    disk.check_with_refresh(&data, |live| {
        live.busy_tasks.insert("new".to_owned());
    })
    .unwrap();
    assert_eq!(disk.requests, vec![Request::Expedite("closed".into())]);
    assert!(!exists(&disk, "workspace/tasks/closed/repo/node_modules"));
    for name in [
        "givenup", "person", "open", "busy", "locked", "tracked", "dirty", "new", "unknown",
    ] {
        assert!(
            exists(
                &disk,
                &format!("workspace/tasks/{name}/repo/node_modules/x")
            ),
            "{name}"
        );
    }
}

#[test]
fn active_parent_subtask_reviewer_and_main_lane_protect_their_folders() {
    use runner_rust::placement::Lane;

    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({}));
    for (task, bot) in [
        ("parent", "dev"),
        ("child", "dev"),
        ("review", "dev"),
        ("other", "dev"),
        ("main-task", "ops"),
        ("removed-link", "ops"),
    ] {
        data.files.insert(
            format!("workspace/tasks/{task}/node_modules/x").into(),
            "bytes".into(),
        );
        data.worktrees.push(json!({
            "owner":format!("bot:{bot}"), "task_id":task, "task_status":"done",
            "path":format!("tasks/{task}/repo")
        }));
    }
    let dev = Lane::of(&json!({
        "bot":"bot:dev", "lane":"task:parent", "task":{"id":"child"}
    }))
    .unwrap();
    data.protect_lanes([&dev]);
    let reviewer = Lane::of(&json!({
        "bot":"bot:qa", "lane":"task:unrelated", "task":{"id":"review"}
    }))
    .unwrap();
    let main = Lane::of(&json!({"bot":"bot:ops","lane":"main"})).unwrap();
    disk.check_with_refresh(&data, |live| {
        live.protect_lanes([&reviewer, &main]);
        live.worktrees.pop();
    })
    .unwrap();
    for task in ["parent", "child", "review", "main-task", "removed-link"] {
        let path = format!("workspace/tasks/{task}/node_modules/x");
        assert!(exists(&disk, &path), "{task}");
    }
    assert!(!exists(&disk, "workspace/tasks/other/node_modules/x"));
    let report = disk.report().unwrap();
    let blocked = report["blocked"].as_array().unwrap();
    assert!(blocked.iter().any(|r| r["cause"] == "changed"));
    assert!(
        blocked
            .iter()
            .any(|r| r["cause"] == "in_use" && r["count"] == 2)
    );
}

#[test]
fn cli_lock_on_a_sibling_blocks_removal_until_released() -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};

    let mut disk = DiskCleanup::new()?;
    let mut data = reading(json!({}));
    let locks = disk.root().join("workspace/tasks/.locks");
    fs::create_dir_all(&locks)?;
    let key = |path: &str| Sha256::digest(path.as_bytes())[0];
    let mut links = ["tasks/shared/app", "tasks/shared/lib"];
    links.sort_by_key(|path| key(path));
    let [first, second] = links;
    for (path, owner) in [(first, "bot:a"), (second, "bot:a"), (first, "bot:b")] {
        data.worktrees.push(json!({
            "owner":owner,"task_id":"a","task_status":"done","path":path
        }));
    }
    let cache = format!("workspace/{first}/node_modules");
    data.files.insert(format!("{cache}/x").into(), "out".into());
    let busy = locks.join(format!("{:02x}", key(second)));
    let other = locks.join(format!("{:02x}", key(first)));
    let cli = fs::File::create_new(busy)?;
    cli.try_lock()?;
    disk.check(&data)?;
    assert!(exists(&disk, &cache));
    assert_eq!(disk.report().unwrap()["blocked"][0]["cause"], "in_use");
    if key(first) != key(second) {
        let available = fs::File::options().write(true).open(other)?;
        available.try_lock()?;
    }
    drop(cli);
    data.now += 1800;
    disk.check(&data)?;
    assert!(!exists(&disk, &cache));
    Ok(())
}

#[cfg(unix)]
#[test]
fn redirected_cli_locks_keep_caches_and_do_not_create_external_files() -> std::io::Result<()> {
    use std::os::unix::fs::symlink;

    let mut disk = DiskCleanup::new()?;
    let data = reading(json!({
        "files":{"workspace/tasks/one/node_modules/lib":"keep"},
        "worktrees":[{"owner":"bot:a","path":"tasks/one/r","task_status":"done"}]
    }));
    let tasks = disk.root().join("workspace/tasks");
    fs::create_dir(&tasks)?;
    let outside = tempfile::tempdir()?;
    symlink(outside.path(), tasks.join(".locks"))?;
    disk.check(&data)?;
    assert!(exists(&disk, "workspace/tasks/one/node_modules/lib"));
    assert!(outside.path().read_dir()?.next().is_none());
    Ok(())
}

#[test]
fn newly_held_reassigned_and_unverified_repositories_survive() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "tmp/work/file":"keep","home/.cache/uv/build":"keep","workspace/bot-back.data/notes":"keep",
        "workspace/bot-unknown.data/project/.git/HEAD":"dirty",
        "workspace/bot-done.data/project/.git/HEAD":"published",
        "workspace/bot-bare.data/project/HEAD":"x","workspace/bot-bare.data/project/objects":"y",
        "workspace/bot-bare.data/project/refs":"z"
    },"published":["workspace/bot-done.data/project"]}));
    disk.check_with_refresh(&data, |live| {
        live.assigned
            .as_mut()
            .unwrap()
            .insert("bot-back".to_owned());
        live.held
            .as_mut()
            .unwrap()
            .extend(["tmp/work/file", "home/.cache/uv/build"].map(std::path::PathBuf::from));
    })
    .unwrap();
    assert!(!exists(&disk, "workspace/bot-done.data"));
    for kept in [
        "tmp/work/file",
        "home/.cache/uv/build",
        "workspace/bot-back.data",
        "workspace/bot-unknown.data",
        "workspace/bot-bare.data",
    ] {
        assert!(exists(&disk, kept), "{kept}");
    }
}

#[test]
fn unknown_process_inventory_and_unknown_assignments_fail_closed() {
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({"held":null,"assigned":null,"files":{
        "workspace/bot-x.data/bytes":"keep","tmp/work/file":"keep","home/.cache/pip/files":"keep"}}));
    disk.check(&data).unwrap();
    assert!(exists(&disk, "tmp/work"));
    assert!(exists(&disk, "home/.cache/pip"));
    data.held = Some(Default::default());
    data.now += 1800;
    disk.check(&data).unwrap();
    assert!(exists(&disk, "workspace/bot-x.data"));
}

#[test]
fn keep_mount_credentials_links_and_in_use_are_bounded_and_redacted() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "tmp/runner/config":"x","tmp/mount/bytes":"x","tmp/secret/auth.json":"x","tmp/key/private.pem":"x",
        "tmp/profile/Login Data":"x","tmp/held/bytes":"x","tmp/linked/.git/worktrees/other/gitdir":"x",
        "tmp/safe":"x","home/.cache/pip/.git/HEAD":"repo"
    },"keep":["tmp/runner/config"],"held":["tmp/held/bytes"],"mounts":["tmp/mount"],
    "volumes":{"home":{"device":0,"before":1,"after":2},"docker":{"device":2,"before":1,"after":2}},
    "builder":{"dedicated":false,"elapsed_seconds":0,"reclaimed_bytes":999}}));
    disk.check(&data).unwrap();
    for path in [
        "tmp/runner",
        "tmp/mount",
        "tmp/secret",
        "tmp/key",
        "tmp/profile",
        "tmp/held",
        "tmp/linked",
        "home/.cache/pip",
    ] {
        assert!(exists(&disk, path), "{path}");
    }
    assert!(!exists(&disk, "tmp/safe"));
    let report = disk.report().unwrap();
    assert_eq!(report["volumes"].as_array().unwrap().len(), 2);
    let reasons = report["blocked"].as_array().unwrap();
    assert_eq!(reasons.len(), 5);
    assert!(
        reasons
            .windows(2)
            .all(|pair| pair[0]["bytes"].as_u64() >= pair[1]["bytes"].as_u64())
    );
    assert!(!report.to_string().contains("auth.json"));
    assert_eq!(report["classes"][0]["kind"], "tmp");
    assert_eq!(
        report["classes"][0]["reclaimed_bytes"],
        report["freed_bytes"]
    );
    let old = without_details(report);
    assert!(old.get("volumes").is_none() && old.get("blocked").is_none());
    assert!(old["classes"][0].get("reclaimed_bytes").is_none());
    assert!(disk.requests.is_empty());
}

#[cfg(unix)]
#[test]
fn links_into_and_out_of_the_fixture_are_never_followed() {
    use std::os::unix::fs::symlink;
    let mut disk = DiskCleanup::new().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("sentinel"), "original").unwrap();
    symlink(outside.path(), disk.root().join("tmp/escape")).unwrap();
    symlink(outside.path(), disk.root().join("home/.cache")).unwrap();
    fs::create_dir(disk.root().join("tmp/nested")).unwrap();
    symlink(
        disk.root().join("home/.ssh"),
        disk.root().join("tmp/nested/ref"),
    )
    .unwrap();
    let data = reading(json!({"now":2_100_000_000}));
    disk.check(&data).unwrap();
    assert!(exists(&disk, "tmp/nested/ref"));
    assert!(exists(&disk, "tmp/escape"));
    assert_eq!(
        fs::read(outside.path().join("sentinel")).unwrap(),
        b"original"
    );
}

#[test]
fn checksum_exceptions_need_matching_bytes_and_never_cover_browser_data() {
    use sha2::{Digest, Sha256};
    let hash = format!("{:x}", Sha256::digest(b"sample"));
    let list = json!({"files":{"auth.json":hash,"Cookies":hash}}).to_string();
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "home/.cargo/registry/src/pkg/auth.json":"sample",
        "home/.cargo/registry/src/pkg/.cargo-checksum.json":list,
        "home/.cache/uv/pkg/auth.json":"changed",
        "home/.cache/uv/pkg/.cargo-checksum.json":list,
        "home/.npm/_cacache/pkg/Cookies":"sample",
        "home/.npm/_cacache/pkg/.cargo-checksum.json":list
    }}));
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "home/.cargo/registry/src"));
    assert!(exists(&disk, "home/.cache/uv"));
    assert!(exists(&disk, "home/.npm/_cacache"));
}

fn wheel_entry(member: &str, bytes: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(bytes));
    format!("{member},sha256={digest},{}\n", bytes.len())
}

#[test]
fn wheel_cache_rechecks_bytes_after_planning_even_if_size_and_mtime_match() -> std::io::Result<()> {
    let mut disk = DiskCleanup::new()?;
    let record = wheel_entry("demo/data/auth.json", b"before");
    let data = reading(json!({"files":{
        "home/.cache/pip/expanded/demo/data/auth.json":"before",
        "home/.cache/pip/expanded/demo-1.dist-info/RECORD":record,
        "home/.cache/uv/archive-v0/one/demo/data/auth.json":"before",
        "home/.cache/uv/archive-v0/one/demo-1.dist-info/RECORD":record
    }}));
    let path = disk
        .root()
        .join("home/.cache/uv/archive-v0/one/demo/data/auth.json");
    disk.check_with_refresh(&data, |_| {
        let original = fs::metadata(&path).unwrap();
        fs::write(&path, b"edited").unwrap();
        let file = fs::File::open(&path).unwrap();
        file.set_modified(original.modified().unwrap()).unwrap();
        let updated = file.metadata().unwrap();
        assert_eq!(updated.len(), original.len());
        assert_eq!(updated.modified().unwrap(), original.modified().unwrap());
    })?;
    assert!(!exists(&disk, "home/.cache/pip"));
    assert_eq!(fs::read(path)?, b"edited");
    let report = disk.report().unwrap();
    assert_eq!(report["blocked"][0]["cause"], "credential_name");
    assert_eq!(report["classes"][0]["count"], 1);
    Ok(())
}

#[test]
fn wheel_cache_requires_the_exact_member_and_never_exempts_browser_or_key_files() {
    for (member, record) in [
        ("pkg/hosts.yml", "pkg/hosts.yml,,\n".to_owned()),
        ("pkg/auth.json", wheel_entry("other/auth.json", b"sample")),
        (
            "pkg/credentials.py",
            wheel_entry("pkg/credentials.py", b"old"),
        ),
        ("pkg/Cookies", wheel_entry("pkg/Cookies", b"sample")),
        ("pkg/id_ed25519", wheel_entry("pkg/id_ed25519", b"sample")),
    ] {
        let mut disk = DiskCleanup::new().unwrap();
        let path = format!("home/.cache/uv/archive-v0/one/{member}");
        let data = reading(json!({"files":{
            (path.clone()):"sample",
            "home/.cache/uv/archive-v0/one/demo-1.dist-info/RECORD":record
        }}));
        disk.check(&data).unwrap();
        assert!(exists(&disk, &path), "{member}");
        let report = disk.report().unwrap();
        assert_eq!(report["blocked"][0]["cause"], "credential_name");
    }
}

#[test]
fn wheel_cache_hashes_raw_bytes_and_requires_bounded_metadata() -> std::io::Result<()> {
    let mut disk = DiskCleanup::new()?;
    let bytes = [0xff, 0x00, 0xfe];
    let record = wheel_entry("demo/credentials.pyc", &bytes);
    let mut data = reading(json!({"free_bytes":50*GIB,"files":{
        "home/.cache/uv/demo/credentials.pyc":"abc",
        "home/.cache/uv/demo-1.dist-info/RECORD":record,
        "home/.cache/pip/demo/auth.json":"sample",
        "home/.cache/pip/demo-1.dist-info/RECORD":
            wheel_entry("demo/auth.json", b"sample") + &"x".repeat(1024 * 1024)
    }}));
    disk.check(&data)?;
    let binary = disk.root().join("home/.cache/uv/demo/credentials.pyc");
    fs::write(binary, bytes)?;
    data.free_bytes = GIB;
    disk.check(&data)?;
    assert!(!exists(&disk, "home/.cache/uv"));
    assert!(exists(&disk, "home/.cache/pip/demo/auth.json"));
    Ok(())
}

#[test]
fn temporary_packages_require_membership_in_the_nearest_installation() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "tmp/venv/lib/site-packages/demo/credentials.py":"sample",
        "tmp/venv/lib/site-packages/demo-1.dist-info/RECORD":"demo/credentials.py,,\n",
        "tmp/venv/lib/dist-packages/demo/tokens.py":"sample",
        "tmp/venv/lib/dist-packages/demo-1.dist-info/RECORD":"demo/tokens.py,,\n",
        "tmp/unlisted/site-packages/demo/auth.json":"sample",
        "tmp/unlisted/site-packages/demo-1.dist-info/RECORD":"demo/other.py,,\n",
        "tmp/loose/demo/auth.json":"sample",
        "tmp/loose/demo-1.dist-info/RECORD":wheel_entry("demo/auth.json", b"sample"),
        "tmp/scoped/node_modules/@demo/lib/package.json":r#"{"name":"@demo/lib"}"#,
        "tmp/scoped/node_modules/@demo/lib/data/auth.json":"sample",
        "tmp/wrong/node_modules/lib/package.json":r#"{"name":"other"}"#,
        "tmp/wrong/node_modules/lib/auth.json":"sample",
        "tmp/nested/site-packages/node_modules/lib/auth.json":"sample",
        "tmp/nested/site-packages/demo-1.dist-info/RECORD":
            wheel_entry("node_modules/lib/auth.json", b"sample"),
        "tmp/profile/node_modules/lib/package.json":r#"{"name":"lib"}"#,
        "tmp/profile/node_modules/lib/Default/Cookies":"sample"
    }}));
    disk.check(&data).unwrap();
    assert!(!exists(&disk, "tmp/venv"));
    assert!(!exists(&disk, "tmp/scoped"));
    for name in ["unlisted", "loose", "wrong", "nested", "profile"] {
        assert!(exists(&disk, &format!("tmp/{name}")), "{name}");
    }
    assert_eq!(disk.report().unwrap()["blocked"][0]["count"], 5);
}

#[test]
fn temporary_wheel_membership_cannot_override_a_bad_digest_or_late_edit() {
    let mut disk = DiskCleanup::new().unwrap();
    let member = "demo/auth.json";
    let data = reading(json!({"files":{
        "tmp/clean/site-packages/demo/auth.json":"before",
        "tmp/clean/site-packages/demo.dist-info/RECORD":wheel_entry(member, b"before"),
        "tmp/stale/site-packages/demo/auth.json":"edited",
        "tmp/stale/site-packages/demo.dist-info/RECORD":wheel_entry(member, b"before"),
        "tmp/invalid/site-packages/demo/auth.json":"before",
        "tmp/invalid/site-packages/demo.dist-info/RECORD":"demo/auth.json,sha256=bad,6\n",
        "tmp/conflict/site-packages/demo/auth.json":"before",
        "tmp/conflict/site-packages/demo.dist-info/RECORD":
            wheel_entry(member, b"before") + "demo/auth.json,sha256=bad,6\n",
        "tmp/late/site-packages/demo/auth.json":"before",
        "tmp/late/site-packages/demo.dist-info/RECORD":"demo/auth.json,,\n"
    }}));
    let late = disk.root().join("tmp/late/site-packages/demo/auth.json");
    disk.check_with_refresh(&data, |_| {
        fs::write(&late, b"edited").unwrap();
    })
    .unwrap();
    assert!(!exists(&disk, "tmp/clean"));
    for name in ["stale", "invalid", "conflict"] {
        assert!(exists(&disk, &format!("tmp/{name}")), "{name}");
    }
    assert_eq!(fs::read(late).unwrap(), b"edited");
    let report = disk.report().unwrap();
    let blocked = report["blocked"].as_array().unwrap();
    assert!(blocked.iter().any(|row| row["cause"] == "changed"));
    assert!(
        blocked
            .iter()
            .any(|row| row["cause"] == "credential_name" && row["count"] == 3)
    );
}

#[test]
fn generated_caches_resume_in_batches_after_assignment_loss_or_wake() {
    let mut disk = DiskCleanup::new().unwrap();
    let mut data = reading(json!({"free_bytes":50*GIB,"assigned":["bot-old"]}));
    for n in 0..12 {
        let project = format!("workspace/bot-old.data/project-{n}");
        data.published.insert(project.clone().into());
        for marker in [
            ".git",
            "package.json",
            "package-lock.json",
            "node_modules/.package-lock.json",
        ] {
            data.files
                .insert(format!("{project}/{marker}").into(), "synthetic".to_owned());
        }
    }
    disk.check(&data).unwrap();
    assert!(disk.report().is_none());
    data.assigned = Some(Default::default());
    disk.check(&data).unwrap();
    assert_eq!(disk.report().unwrap()["classes"][0]["count"], 10);
    disk.check(&data).unwrap();
    assert_eq!(disk.report().unwrap()["classes"][0]["count"], 2);
    assert_eq!(disk.check(&data).unwrap(), None);
    disk.woke();
    assert_eq!(disk.check(&data).unwrap(), Some(Sweep::Generated));
    assert!(exists(
        &disk,
        "workspace/bot-old.data/project-1/package.json"
    ));
}

#[test]
fn maintenance_is_managed_bounded_and_stops_before_idle_sessions_at_headroom() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "workspace/repos/base/.git/tico-managed":"fake","workspace/repos/busy/.git/tico-managed":"fake",
        "workspace/repos/manual/.git/HEAD":"fake","workspace/sessions/bot-a/t/work":"x",
        "workspace/sessions/bot-else/old/work":"x"
    },"assigned":["bot-a"],"locked":["workspace/repos/busy"],
    "sessions":[{"bot":"a","task":"t","closed":true,"idle_seconds":1},
        {"bot":"else","task":"old","closed":false,"idle_seconds":3600}],
    "published":["workspace/sessions/bot-a/t","workspace/sessions/bot-else/old"],
    "git_reclaimed":{"workspace/repos/base":1,"workspace/repos/busy":2,"workspace/repos/manual":3},
    "builder":{"dedicated":true,"elapsed_seconds":5,"reclaimed_bytes":19*GIB}}));
    disk.check(&data).unwrap();
    assert_eq!(
        disk.requests,
        vec![
            Request::WorktreePrune("workspace/repos/base".into()),
            Request::BuilderPrune {
                unused_seconds: 3600,
                timeout_seconds: 60
            }
        ]
    );
    assert_eq!(disk.report().unwrap()["still_low"], false);
    assert!(exists(&disk, "workspace/sessions/bot-a/t"));
    assert!(!exists(&disk, "workspace/sessions/bot-else/old"));
}

#[test]
fn builder_timeout_falls_through_to_idle_session_cleanup() {
    let mut disk = DiskCleanup::new().unwrap();
    let data = reading(json!({"files":{
        "workspace/sessions/bot-a/t/work":"x","workspace/sessions/bot-a/live/work":"x",
        "workspace/sessions/bot-a/dirty/work":"x"
    },"assigned":["bot-a"],"sessions":[{"bot":"a","task":"t","closed":false,"idle_seconds":DAY},
        {"bot":"a","task":"live","closed":false,"idle_seconds":DAY-1},
        {"bot":"a","task":"dirty","closed":true,"idle_seconds":1}],
    "published":["workspace/sessions/bot-a/t","workspace/sessions/bot-a/live"],
    "builder":{"dedicated":true,"elapsed_seconds":61,"reclaimed_bytes":19*GIB}}));
    disk.check(&data).unwrap();
    assert!(exists(&disk, "workspace/sessions/bot-a/live"));
    assert!(exists(&disk, "workspace/sessions/bot-a/dirty"));
    assert!(!exists(&disk, "workspace/sessions/bot-a/t"));
    assert_eq!(
        disk.report().unwrap()["classes"][0]["kind"],
        "idle_session_worktree"
    );
}

#[test]
fn published_checkout_keeps_equal_length_late_edit_after_mtime_restore() -> std::io::Result<()> {
    use std::io::Write;
    let mut disk = DiskCleanup::new()?;
    let mut data = reading(json!({
        "files": {
            "workspace/bot-edited.data/repo/.git/HEAD":"published",
            "workspace/bot-edited.data/repo/notes.txt":"before",
            "workspace/bot-clean.data/repo/.git/HEAD":"published",
            "workspace/bot-clean.data/repo/notes.txt":"before"
        },
        "published":["workspace/bot-edited.data/repo","workspace/bot-clean.data/repo"],
        "tracked":["workspace/bot-edited.data/repo/notes.txt","workspace/bot-clean.data/repo/notes.txt"]
    }));
    let edited = disk.root().join("workspace/bot-edited.data/repo/notes.txt");
    let clean = disk.root().join("workspace/bot-clean.data");
    let sweep = disk.check_with_refresh(&data, |_| {
        assert!(clean.exists());
        assert_eq!(fs::read(&edited).unwrap(), b"before");
        let mut writer = fs::OpenOptions::new().write(true).open(&edited).unwrap();
        let old = writer.metadata().unwrap();
        writer.write_all(b"edited").unwrap();
        writer.set_modified(old.modified().unwrap()).unwrap();
        let now = writer.metadata().unwrap();
        assert_eq!(old.len(), now.len());
        assert_eq!(old.modified().unwrap(), now.modified().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(old.blocks(), now.blocks());
        }
    })?;
    assert_eq!(sweep, Some(Sweep::Low));
    assert!(!clean.exists());
    assert_eq!(fs::read(&edited)?, b"edited");
    let report = disk.report().unwrap();
    assert_eq!(report["classes"][0]["count"], 1);
    assert_eq!(report["blocked"][0]["cause"], "changed");
    data.now += 1800;
    assert_eq!(disk.check(&data)?, Some(Sweep::Low));
    assert_eq!(fs::read(edited)?, b"edited");
    Ok(())
}

#[cfg(unix)]
fn checkout_files(data: &mut Snapshot, repo: &str) {
    for (member, text) in [
        (".gitignore", "node_modules/\ntarget/\n.env\n"),
        ("app.log", "before"),
    ] {
        let path = std::path::Path::new(repo).join(member);
        data.tracked.insert(path.clone());
        data.files.insert(path, text.to_owned());
    }
    data.published.insert(repo.into());
}

#[cfg(unix)]
#[test]
fn departed_checkout_rechecks_assignment_open_path_and_git_lock_before_removal()
-> std::io::Result<()> {
    use std::time::{Duration, UNIX_EPOCH};

    let mut data = reading(json!({}));
    let repo = "workspace/bot-qa.data/repo";
    checkout_files(&mut data, repo);
    let mut disk = DiskCleanup::with_checkouts(&data, &[repo])?;
    let folder = disk.root().join("workspace/bot-qa.data");
    let git = folder.join("repo/.git");
    let lock = git.join("index.lock");
    let log = folder.join("repo/app.log");
    let old = UNIX_EPOCH + Duration::from_secs(NOW - 2 * DAY);
    let mut open = None;
    for event in ["reassigned", "opened", "locked", "idle"] {
        let pass = disk.check_with_refresh(&data, |live| {
            assert!(git.join("index").is_file());
            assert!(git.join("refs/remotes/origin/main").is_file());
            match event {
                "reassigned" => {
                    live.assigned.as_mut().unwrap().insert("bot-qa".into());
                }
                "opened" => {
                    open = Some(fs::File::open(&log).unwrap());
                    let relative = format!("{repo}/app.log");
                    live.held.as_mut().unwrap().insert(relative.into());
                }
                "locked" => {
                    fs::File::create_new(&lock)
                        .unwrap()
                        .set_modified(old)
                        .unwrap();
                    fs::File::open(&git).unwrap().set_modified(old).unwrap();
                }
                _ => {}
            }
        })?;
        assert_eq!(pass, Some(Sweep::Low));
        let report = disk.report().unwrap();
        if event == "idle" {
            assert!(!folder.exists());
            assert_eq!(report["classes"][0]["kind"], "orphaned_bot_data");
            assert!(report["classes"][0]["reclaimed_bytes"].as_u64().unwrap() > 0);
        } else {
            assert_eq!(report["blocked"][0]["cause"], "in_use", "{event}");
            assert_eq!(report["freed_bytes"], 0);
            assert_eq!(fs::read(&log)?, b"before");
            assert!(folder.join("repo/.gitignore").is_file());
        }
        drop(open.take());
        if event == "locked" {
            fs::remove_file(&lock)?;
            fs::File::open(&git)?.set_modified(old)?;
        }
        data.now += 1800;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn task_scratch_requires_a_clean_index_and_only_ignored_build_files() -> std::io::Result<()> {
    let mut data = reading(json!({}));
    let repo = "workspace/tasks/closed/repo";
    checkout_files(&mut data, repo);
    data.worktrees.push(json!({
        "path":"tasks/closed/repo","owner":"bot:qa","task_status":"done"
    }));
    let vendored = format!("{repo}/node_modules/lib");
    data.files.insert(vendored.clone().into(), "source".into());
    data.tracked.insert(vendored.clone().into());
    let target = format!("{repo}/target");
    data.files.insert(
        format!("{target}/CACHEDIR.TAG").into(),
        "Signature: 8a477f597d28d172789f06886806bc55".into(),
    );
    data.files
        .insert(format!("{target}/output").into(), "before".into());
    for case in ["ordinary", "ignored", "late", "edited", "clean"] {
        let mut input = data.clone();
        if matches!(case, "ordinary" | "ignored") {
            let name = if case == "ordinary" {
                "new\nnotes"
            } else {
                ".env"
            };
            input
                .files
                .insert(format!("{repo}/{name}").into(), "draft".into());
        }
        let mut disk = DiskCleanup::with_checkouts(&input, &[repo])?;
        let work = disk.root().join(repo);
        disk.check_with_refresh(&input, |_| {
            if case == "late" {
                fs::write(work.join("draft"), "unsaved").unwrap();
            }
            if case == "edited" {
                let path = work.join("app.log");
                let stamp = path.metadata().unwrap().modified().unwrap();
                fs::write(&path, "edited").unwrap();
                fs::File::open(path).unwrap().set_modified(stamp).unwrap();
            }
        })?;
        assert_eq!(exists(&disk, &target), case != "clean", "{case}");
        assert!(exists(&disk, &vendored));
        assert!(work.join(".git/index").is_file());
        if case == "late" {
            assert_eq!(fs::read(work.join("draft"))?, b"unsaved");
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn scratch_registrations_must_stay_inside_the_fixture_and_protect_live_worktrees() {
    let data = reading(json!({"files":{
        "workspace/elsewhere/.git":"worktree",
        "tmp/live/repo/.git/worktrees/id/gitdir":"../../../../../../workspace/elsewhere/.git\n",
        "tmp/stale/repo/.git/worktrees/id/gitdir":"../../../../../../workspace/gone/.git\n",
        "tmp/internal/repo/.git/worktrees/id/gitdir":"../../../../sibling/.git\n",
        "tmp/internal/sibling/.git":"worktree",
        "tmp/escape/repo/.git/worktrees/id/gitdir":"../../../../../../../gone/.git",
        "tmp/empty/repo/.git/worktrees/id/gitdir":"",
        "tmp/mounted/repo/.git/worktrees/id/gitdir":"../../../../../../workspace/mounted/.git",
        "tmp/unrelated/repo/.git/HEAD":"scratch",
        "tmp/unrelated/private/credentials.rs":"not in the checkout"
    },"mounts":["workspace/mounted"]}));
    let mut disk = DiskCleanup::new().unwrap();
    disk.check(&data).unwrap();
    for kept in ["live", "escape", "empty", "mounted", "unrelated"] {
        assert!(exists(&disk, &format!("tmp/{kept}")), "{kept}");
    }
    assert!(exists(&disk, "workspace/elsewhere/.git"));
    assert!(!exists(&disk, "tmp/stale"));
    assert!(!exists(&disk, "tmp/internal"));
}

#[test]
fn cache_member_edits_with_restored_timestamp_and_size_survive_refresh() -> std::io::Result<()> {
    let mut disk = DiskCleanup::new()?;
    let data = reading(json!({"files":{
        "workspace/tasks/done/node_modules/lib":"before",
        "home/.cache/pip/output":"before",
        "home/.cache/uv/output":"before"
    },"worktrees":[{"path":"tasks/done/app","owner":"bot:qa","task_status":"done"}]}));
    let changed = [
        "workspace/tasks/done/node_modules/lib",
        "home/.cache/pip/output",
    ]
    .map(|p| disk.root().join(p));
    disk.check_with_refresh(&data, |_| {
        for path in &changed {
            let old = path.metadata().unwrap().modified().unwrap();
            fs::write(path, "edited").unwrap();
            fs::File::open(path).unwrap().set_modified(old).unwrap();
        }
    })?;
    for path in changed {
        assert_eq!(fs::read(path)?, b"edited");
    }
    assert!(!exists(&disk, "home/.cache/uv"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn departed_checkout_needs_git_evidence_even_when_provider_says_published() -> std::io::Result<()> {
    let mut data = reading(json!({}));
    let clean = "workspace/bot-clean.data/app";
    let dirty = "workspace/bot-dirty.data/app";
    let ignored = "workspace/bot-ignored.data/app";
    let lost = "workspace/bot-lost.data/app";
    let paths = [clean, dirty, ignored, lost];
    for repo in paths {
        checkout_files(&mut data, repo);
        data.files
            .insert(format!("{repo}/node_modules/build").into(), "cache".into());
    }
    data.files
        .insert(format!("{dirty}/draft").into(), "new".into());
    data.files
        .insert(format!("{ignored}/.env").into(), "local".into());
    let mut disk = DiskCleanup::with_checkouts(&data, &paths)?;
    let marker = disk.root().join(lost).join(".git");
    let moved = disk.root().join("saved-index");
    disk.check_with_refresh(&data, |_| fs::rename(&marker, &moved).unwrap())?;
    assert!(!exists(&disk, "workspace/bot-clean.data"));
    assert!(exists(&disk, &format!("{dirty}/draft")));
    assert!(exists(&disk, &format!("{ignored}/.env")));
    assert!(exists(&disk, &format!("{lost}/app.log")));
    assert_eq!(disk.report().unwrap()["classes"][0]["count"], 1);
    Ok(())
}

#[test]
fn checkout_setup_refuses_unmanaged_roots_and_supplied_git_metadata() {
    for path in [
        "../workspace/tasks/t",
        "tmp/scratch",
        "home/repo",
        "workspace/repos/base",
        "workspace/tasks/.locks",
        "workspace/tasks/t",
    ] {
        let mut data = reading(json!({"files":{"workspace/tasks/t/.gitignore":"build/"}}));
        if path == "workspace/tasks/t" {
            data.files
                .insert("workspace/.git/config".into(), "synthetic".into());
        }
        assert!(DiskCleanup::with_checkouts(&data, &[path]).is_err());
    }
}
