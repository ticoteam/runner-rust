use runner_rust::host_readiness::HostReadiness;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn heartbeat(host: &mut HostReadiness, root: &Path, integrations: Value) -> Value {
    let mut body = json!({"readiness":{"bots":{}}});
    host.update(root, &integrations, &mut body);
    assert_eq!(body["readiness"]["bots"], json!({}));
    body
}

const MACHINE: &str = "30313233343536373839616263646566";

#[tokio::test]
async fn synthetic_identity_uses_salted_uuid_bytes_and_stays_with_its_owner() {
    let dir = tempfile::tempdir().unwrap();
    let mut owner = HostReadiness::default();
    let fixture = json!({"synthetic_device":{"machine_id":format!(" {MACHINE}\n")}});
    let first = heartbeat(&mut owner, dir.path(), fixture);
    let expected = Sha256::digest(b"tico:device-id:v1\x000123456789abcdef");
    assert_eq!(first["device_id"], format!("{expected:x}"));
    assert!(!first.to_string().contains(MACHINE));

    let changed = json!({"synthetic_device":{"machine_id":"aea85e4c-1b51-430f-9b39-62be38c02069"}});
    let same = heartbeat(&mut owner, dir.path(), changed.clone());
    let other = heartbeat(&mut HostReadiness::default(), dir.path(), changed);
    assert_eq!(first["device_id"], same["device_id"]);
    assert!(other["device_id"].is_string());
    assert_ne!(first["device_id"], other["device_id"]);
}

#[tokio::test]
async fn only_the_quoted_platform_uuid_is_used_from_synthetic_ioreg() {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = [
        json!({"synthetic_device":{"machine_id":MACHINE}}),
        json!({"synthetic_device":{"ioreg":r#"
            "IOPlatformSerialNumber" = "aea85e4c-1b51-430f-9b39-62be38c02069"
            "IOPlatformUUID" = "30313233-3435-3637-3839-616263646566"
        "#}}),
    ];
    let [linux, mac] =
        fixtures.map(|fixture| heartbeat(&mut HostReadiness::default(), dir.path(), fixture));
    assert!(linux["device_id"].is_string());
    assert_eq!(mac["device_id"], linux["device_id"]);
}

#[tokio::test]
async fn no_host_fallback_for_absent_placeholder_or_container_ids() {
    let dir = tempfile::tempdir().unwrap();
    for fixture in [
        Value::Null,
        json!({"machine_id":MACHINE}),
        json!({"synthetic_device":{"machine_id":""}}),
        json!({"synthetic_device":{"machine_id":"uninitialized"}}),
        json!({"synthetic_device":{"machine_id":"0".repeat(32)}}),
        json!({"synthetic_device":{"machine_id":"F".repeat(32)}}),
        json!({"synthetic_device":{"kind":"docker","machine_id":MACHINE}}),
        json!({"synthetic_device":{"ioreg":format!(r#""IOPlatformSerialNumber" = "{MACHINE}""#)}}),
        json!({"synthetic_device":{"ioreg":format!(r#""IOPlatformUUID" = {MACHINE}"#)}}),
    ] {
        let body = heartbeat(&mut HostReadiness::default(), dir.path(), fixture);
        assert!(body.get("device_id").is_none());
    }
    let mut body = json!({"kind":"docker","readiness":{}});
    let fixture = json!({"synthetic_device":{"machine_id":MACHINE}});
    HostReadiness::default().update(dir.path(), &fixture, &mut body);
    assert!(body.get("device_id").is_none());
}

#[cfg(unix)]
mod sessions {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, symlink},
        time::Duration,
    };
    use tokio::time::{sleep, timeout};

    async fn measured(root: &Path) -> Value {
        let mut host = HostReadiness::default();
        let initial = heartbeat(&mut host, root, Value::Null);
        assert!(initial["readiness"].get("session_worktrees").is_none());
        timeout(Duration::from_secs(10), async {
            loop {
                let body = heartbeat(&mut host, root, Value::Null);
                if let Some(report) = body["readiness"].get("session_worktrees") {
                    let at = report["at"].as_str().unwrap();
                    assert!(at.ends_with("+00:00") && !at.contains('.'));
                    chrono::DateTime::parse_from_rfc3339(at).unwrap();
                    break report["bots"].clone();
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }

    fn allocated(path: &Path) -> u64 {
        path.symlink_metadata().unwrap().blocks() * 512
    }

    #[tokio::test]
    async fn allocated_space_counts_links_once_per_bot_across_real_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("jobs/workspace/sessions");
        let qa = sessions.join("bot-qa");
        let one = qa.join("one");
        let two = qa.join("two");
        let nested = two.join("nested");
        let dev = sessions.join("bot-Dev.1_a-b/three");
        for folder in [&one, &nested, &dev] {
            fs::create_dir_all(folder).unwrap();
        }
        let data = one.join("sample");
        fs::write(&data, vec![7u8; 65536]).unwrap();
        fs::hard_link(&data, one.join("again")).unwrap();
        fs::hard_link(&data, nested.join("copy")).unwrap();
        fs::hard_link(&data, dev.join("copy")).unwrap();
        fs::write(qa.join("stray"), vec![1u8; 4096]).unwrap();
        let external = dir.path().join("outside");
        fs::create_dir(&external).unwrap();
        fs::write(external.join("excluded"), vec![2u8; 65536]).unwrap();
        let link = nested.join("pointer");
        symlink(&external, &link).unwrap();
        symlink(&external, qa.join("linked")).unwrap();
        symlink(&qa, sessions.join("bot-alias")).unwrap();
        let bots = measured(dir.path()).await;
        let size = allocated(&one) + allocated(&two) + allocated(&nested) + allocated(&link);
        assert_eq!(
            bots,
            json!({
                "qa":{"count":2, "bytes":size + allocated(&data)},
                "Dev.1_a-b":{"count":1, "bytes":allocated(&dev) + allocated(&data)}
            })
        );
    }

    #[tokio::test]
    async fn counts_only_nonempty_bots_with_server_compatible_names() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("jobs/workspace/sessions");
        let valid = "a".repeat(100);
        for name in [
            "other",
            "bot-",
            "bot-_bad",
            "bot-.bad",
            "bot-nåme",
            "bot-a!",
        ] {
            fs::create_dir_all(sessions.join(name).join("task")).unwrap();
        }
        fs::create_dir_all(sessions.join(format!("bot-{valid}x/task"))).unwrap();
        fs::create_dir_all(sessions.join(format!("bot-{valid}/task"))).unwrap();
        fs::create_dir_all(sessions.join("bot-empty")).unwrap();
        let bots = measured(dir.path()).await;
        assert_eq!(bots.as_object().unwrap().len(), 1);
        assert_eq!(bots[valid.as_str()]["count"], 1);
    }

    #[tokio::test]
    async fn missing_sessions_or_symlinked_workspace_reports_no_bots() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(measured(dir.path()).await, json!({}));
        let other = tempfile::tempdir().unwrap();
        fs::create_dir_all(other.path().join("sessions/bot-qa/task")).unwrap();
        fs::create_dir(dir.path().join("jobs")).unwrap();
        symlink(other.path(), dir.path().join("jobs/workspace")).unwrap();
        assert_eq!(measured(dir.path()).await, json!({}));
    }
}
