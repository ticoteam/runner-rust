use anyhow::{Context, Result};
use runner_rust::{
    accounts::Accounts,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

fn fixture() -> Result<(TempDir, Config)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("runner.json");
    state::write(
        &path,
        &json!({
            "synthetic":true, "url":"http://127.0.0.1:11001",
            "profiles":{
                "shared":{"share_operator":true},
                "private":{"share_operator":false,"runtimes":{"codex":true}}
            },
            "integrations":{"accounts":{
                "bot_keys":{"demo":["pi"]},
                "subscriptions":[{"id":"demo","runtime":"codex","revision":3,
                    "active":true,"capacity":1}]
            }}
        }),
    )?;
    Ok((dir, Config::open(&path)?))
}

fn snapshot(config: &Config) -> Result<PathBuf> {
    let directory = fs::read_dir(config.store()?.0)?
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().starts_with("accounts-"))
        .context("missing account directory")?;
    Ok(directory.path().join("snapshot.json"))
}

fn plan(revision: u64) -> Value {
    json!({"subscriptions":[{"runtime":"codex","id":"demo","revision":revision}]})
}

#[test]
fn reservation_revision_and_hold_survive_worker_exit() -> Result<()> {
    let hop = json!({"runtime":"codex"});
    const CHILD: &str = "SYNTHETIC_ACCOUNTS_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let accounts = Accounts::open(&Config::open(&PathBuf::from(path))?)?;
        let row = &accounts.subscription_report(100)[0];
        assert_eq!(row["busy"], 1);
        assert_eq!(row["usage"]["input"], 7);
        assert!(accounts.choose_at(&plan(3), &hop, 100).is_err());
        accounts.refresh("codex", "demo", 4, true)?;
        let next = accounts.choose_at(&plan(4), &hop, 100)?;
        next.try_record_at(
            &json!({"kind":"tokens","usage":{
                "input":11,"cached":5,"cache_write":3,"cache_write_1h":2,"output":9
            }}),
            100,
        )?;
        next.try_record_at(
            &json!({"kind":"turn_failed","limit":true,"capacity":true}),
            100,
        )?;
        // Bypass the destructor. The next process must recognize an abandoned
        // reservation while preserving another process's running turn.
        std::mem::forget(next);
        return Ok(());
    }

    let (_dir, config) = fixture()?;
    let accounts = Accounts::open(&config)?;
    let old = accounts.choose_at(&plan(3), &hop, 100)?;
    old.try_record_at(&json!({"kind":"tokens","usage":{"input":7}}), 100)?;
    let status = Command::new(std::env::current_exe()?)
        .stdout(std::process::Stdio::null())
        .args([
            "--exact",
            "reservation_revision_and_hold_survive_worker_exit",
            "--test-threads=1",
        ])
        .env(CHILD, &config.path)
        .status()?;
    assert!(status.success());
    assert!(!old.current());
    old.try_record_at(&json!({"kind":"turn_completed","status":"completed"}), 102)?;
    old.try_record_at(&json!({"kind":"tokens","usage":{"input":100}}), 103)?;
    let reopened = Accounts::open(&config)?;
    let row = &reopened.subscription_report(104)[0];
    assert_eq!(row["revision"], 4);
    assert_eq!(row["busy"], 0);
    assert_eq!(
        row["usage"],
        json!({
            "input":11,"cached":5,"cache_write":3,"cache_write_1h":2,"output":9
        })
    );
    assert!(reopened.choose_at(&plan(4), &hop, 219).is_err());
    assert!(reopened.choose_at(&plan(3), &hop, 220).is_err());
    let current = reopened.choose_at(&plan(4), &hop, 220)?;
    drop(old);
    assert!(accounts.choose_at(&plan(4), &hop, 221).is_err());
    drop(current);
    assert!(accounts.choose_at(&plan(4), &hop, 222).is_ok());
    accounts.refresh("codex", "demo", 5, false)?;
    assert!(
        Accounts::open(&config)?
            .choose_at(&plan(5), &hop, 223)
            .is_err()
    );
    assert!(
        !fs::read_dir(snapshot(&config)?.parent().unwrap())?.any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".lease"))
    );
    Ok(())
}

#[test]
fn shared_windows_private_logins_and_bot_rejections_are_independent() -> Result<()> {
    let (_dir, config) = fixture()?;
    let codex = json!({"runtime":"codex"});
    let pi = json!({"runtime":"pi"});
    let shared = json!({"profile":"shared"});
    let private = json!({"profile":"private"});
    let demo = json!({"bot":"demo"});
    {
        let accounts = Accounts::open(&config)?;
        let lease = accounts.choose_at(&shared, &codex, 100)?;
        lease.try_record_at(
            &json!({"kind":"rate_limits","window_minutes":300,
            "used_percent":100,"resets_at":"1970-01-01T01:00:00Z"}),
            100,
        )?;
        lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), 100)?;
        accounts
            .choose_at(&demo, &pi, 100)?
            .try_record_at(&json!({"kind":"turn_failed","auth_rejected":true}), 100)?;
    }
    let reopened = Accounts::open(&config)?;
    assert!(reopened.choose_at(&demo, &pi, 399).is_err());
    assert!(reopened.choose_at(&json!({}), &pi, 399).is_ok());
    assert!(reopened.choose_at(&demo, &pi, 400).is_ok());
    assert!(reopened.choose_at(&private, &codex, 401).is_ok());
    assert!(reopened.choose_at(&json!({}), &codex, 3599).is_err());
    assert_eq!(
        reopened.readiness_at(3599)["codex"]["five_hour"]["used_percent"],
        100
    );
    assert!(reopened.choose_at(&shared, &codex, 3600).is_ok());
    assert!(reopened.readiness_at(3600)["codex"]["five_hour"].is_null());
    Ok(())
}

#[test]
fn identity_change_fences_late_usage_and_does_not_persist_discovery() -> Result<()> {
    let (_dir, config) = fixture()?;
    let hop = json!({"runtime":"codex"});
    let accounts = Accounts::open(&config)?;
    let old = accounts.choose(&json!({}), &hop)?;
    let identity = json!({"loggedIn":true,"email":"demo@example.test","extra":"private-marker"});
    old.try_record(&json!({"kind":"rate_limits","window_minutes":300,
        "used_percent":8,"plan_type":"pro","extra":"private-marker"}))?;
    old.try_identity(&identity)?;
    old.list_models(&json!([{"data":[{"id":"model-marker"}]}]))?;
    let reader = Accounts::open(&config)?;
    let new = reader.choose(&json!({"profile":"shared"}), &hop)?;
    assert_eq!(reader.readiness()["codex"]["five_hour"]["used_percent"], 8);
    new.try_identity(&json!({"loggedIn":true,"email":"demo@example.test","authMethod":"apiKey"}))?;
    assert!(!old.current());
    assert!(new.current());
    assert!(old.try_identity(&identity).is_err());
    old.try_record(&json!({"kind":"turn_failed","limit":true}))?;
    let row = &accounts.readiness()["codex"];
    assert!(row["listed_models"].is_null());
    assert!(row["five_hour"].is_null());
    assert!(row["limited_until"].is_null());
    new.try_record(&json!({"kind":"rate_limits","window_minutes":10080,"used_percent":10}))?;
    assert_eq!(accounts.readiness()["codex"]["weekly"]["used_percent"], 10);
    let data = fs::read_to_string(snapshot(&config)?)?;
    for marker in ["example.test", "model-marker", "private-marker"] {
        assert!(!data.contains(marker));
    }
    Ok(())
}

#[test]
fn signout_relogin_config_cleanup_and_corruption_fail_closed() -> Result<()> {
    let (_dir, mut config) = fixture()?;
    assert!(Accounts::new(&config)?.readiness()["codex"].is_object());
    assert!(!config.root().join("runner-state").exists());
    let hop = json!({"runtime":"codex"});
    let private = json!({"profile":"private"});
    let accounts = Accounts::open(&config)?;
    let lease = accounts.choose_at(&private, &hop, 100)?;
    lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), 100)?;
    accounts
        .choose_at(&json!({}), &hop, 100)?
        .try_record_at(&json!({"kind":"turn_failed","limit":true}), 100)?;
    config.profiles.get_mut("private").unwrap().runtimes.clear();
    config.save()?;
    let signed_out = Accounts::open(&config)?;
    assert!(signed_out.choose_at(&private, &hop, 101).is_err());
    assert!(!lease.current());
    config
        .profiles
        .get_mut("private")
        .unwrap()
        .runtimes
        .insert("codex".into(), true);
    config.save()?;
    let again = Accounts::open(&config)?;
    assert!(again.choose_at(&private, &hop, 102).is_ok());
    assert!(again.choose_at(&json!({}), &hop, 102).is_err());
    assert!(!lease.current());
    config.profiles.remove("private");
    config.save()?;
    let removed = Accounts::open(&config)?;
    assert!(removed.choose_at(&private, &hop, 103).is_err());
    let path = snapshot(&config)?;
    assert!(!fs::read_to_string(&path)?.contains("private"));
    fs::write(&path, b"broken")?;
    assert!(Accounts::open(&config).is_err());
    assert!(
        removed
            .choose(&json!({}), &json!({"runtime":"pi"}))
            .is_err()
    );
    assert_eq!(fs::read(&path)?, b"broken");
    Ok(())
}
