use anyhow::{Result, ensure};
use runner_rust::manifest::{
    self, Catalog, Harness, ToolStatus, matches_runtime, newer, parse, py_str, search_path,
    text_or_empty, tools_of, version_key,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

const HARNESS: &str = r#"
id = "demo"
host = "fake"
name = "Demo"
executable = "demo-cli"
providers = ["example"]
"#;

fn spec(fields: &str) -> Result<Harness> {
    Harness::parse(&format!("{HARNESS}\n{fields}"))
}

#[test]
fn current_file_and_current_keys_win_even_when_empty() -> Result<()> {
    let root = tempfile::tempdir()?;
    let current = root.path().join("bot.yaml");
    assert_eq!(manifest::manifest_path(root.path()), current);
    assert!(manifest::read(root.path()).is_err());
    fs::write(root.path().join("employee.yaml"), "access: [board]")?;
    assert_eq!(tools_of(&manifest::read(root.path())?), &json!(["board"]));
    fs::write(&current, "tools: null\naccess: [board]")?;
    assert!(tools_of(&manifest::read(root.path())?).is_null());
    fs::write(&current, "name: [")?;
    assert!(manifest::read(root.path()).is_err());
    assert_eq!(tools_of(&json!({"access": ["api"]})), &json!(["api"]));
    assert_eq!(parse("")?, json!({}));
    Ok(())
}

#[test]
fn yaml_scalar_boundaries_merges_and_tags() -> Result<()> {
    let doc = parse(
        r#"
values: [No, ON, 'no', ~, 017, 0o17, 1e5, 1.5e+3, 1.5e3, .inf, 0x1F, -0b10, 1:30, 1:60, 1_000, _12]
typed: [!!str yes, !!bool 'no', !custom yes, !!float '1.0']
base: &a {count: 1, enabled: off}
extra: &b {count: 2, other: yes}
merged: {enabled: true, <<: [*a, *b]}
1: digit
true: flag
~: missing
"#,
    )?;
    assert_eq!(
        doc["values"],
        json!([
            false, true, "no", null, 15, "0o17", "1e5", 1500.0, "1.5e3", ".inf", 31, -2, 90,
            "1:60", 1000, "_12"
        ])
    );
    assert_eq!(doc["typed"], json!(["yes", false, "yes", 1.0]));
    assert_eq!(
        doc["merged"],
        json!({"count":1,"enabled":true,"other":true})
    );
    assert_eq!(doc["1"], "digit");
    assert_eq!(doc["True"], "flag");
    assert_eq!(doc["None"], "missing");
    assert_eq!(py_str(&json!(1.0)), "1.0");
    assert_eq!(py_str(&json!(7)), "7");
    for v in [Value::Null, json!(false), json!(0), json!([]), json!({})] {
        assert_eq!(text_or_empty(Some(&v)), "");
    }
    assert_eq!(text_or_empty(None), "");
    assert_eq!(text_or_empty(Some(&json!(true))), "True");
    for invalid in [
        "a: *missing",
        "a: [",
        "<<: false",
        "<<: [1]",
        "[]",
        "---\na: b\n---\nc: d",
    ] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
    Ok(())
}

#[test]
fn drift_accepts_only_migrated_gemini_picks() {
    let expected = json!({"runtime":"antigravity","model":"gemini-4-hydrogen"});
    for runtime in [json!("gemini"), Value::Null] {
        let old = json!({"runtime":runtime,"harness":"antigravity","model":"gemini-3.8-flash"});
        assert!(matches_runtime(&old, &expected));
    }
    let neon = json!({"runtime":"gemini","model":"gemini-4-neon"});
    assert!(matches_runtime(
        &neon,
        &json!({"runtime":"antigravity","model":"gemini-4-neon"})
    ));
    for wrong in [
        json!({"runtime":"gemini","model":"gemini-3.8-flash"}),
        json!({"runtime":"gemini","harness":"gemini","model":"gemini-3.8-flash"}),
        json!({"runtime":"codex","harness":"antigravity","model":"gemini-3.8-flash"}),
        json!({"runtime":"gemini","harness":"antigravity","model":"new"}),
        neon,
    ] {
        assert!(!matches_runtime(&wrong, &expected));
    }
    assert!(matches_runtime(&json!({}), &expected));
    assert!(matches_runtime(&expected, &expected));
    assert!(!matches_runtime(&Value::Null, &expected));
}

#[test]
fn shipped_contracts_and_static_script_digest() -> Result<()> {
    use sha2::{Digest, Sha256};
    let Some(root) = std::env::var_os("REFERENCE") else {
        ensure!(
            std::env::var_os("CI").is_none(),
            "CI requires pinned harness data"
        );
        return Ok(());
    };
    let dir = PathBuf::from(root).join("runner-rs/harnesses");
    let catalog = Catalog::load(&dir)?;
    assert_eq!(catalog.iter().count(), 4);
    assert!(
        catalog
            .iter()
            .all(|spec| spec.capabilities.steer && spec.capabilities.persistent_session)
    );
    let profiles = catalog
        .iter()
        .filter(|s| s.capabilities.subscription_profiles)
        .map(|s| s.runtime.as_str())
        .collect::<Vec<_>>();
    assert_eq!(profiles, ["claude", "codex"]);
    let claude = catalog.resolve("claude-code").unwrap();
    assert_eq!(claude.host, "claude");
    assert_eq!(claude.runtime, "claude");
    assert_eq!(claude.bin_relative(), "node_modules/.bin/claude");
    assert_eq!(claude.capabilities.profile_home, "HOME");
    assert!(
        claude.capabilities.repo_commands
            && claude.capabilities.compaction
            && claude.capabilities.resume_after_interrupt
    );
    let status = &claude.capabilities.sign_in_status;
    assert_eq!(status.check, "json");
    assert_eq!(status.field, "loggedIn");
    assert_eq!(status.timeout_s.unwrap().get(), 30);
    let login = claude.login.as_ref().unwrap();
    assert!(login.terminal);
    assert_eq!(login.command, ["auth", "login", "--claudeai"]);
    assert_eq!(login.keychain, ["darwin"]);
    assert_eq!(login.seed, [".claude.json"]);
    assert!(claude.problem("2.1.73").is_some());
    let codex = catalog.runtime("codex").unwrap();
    assert!(codex.capabilities.goal_runs_across_turns);
    assert!(codex.capabilities.resume_after_interrupt);
    assert_eq!(codex.auth.api_key_env, ["OPENAI_API_KEY"]);
    assert_eq!(codex.capabilities.sign_in_status.ready, "logged in");
    assert!(!codex.compatible("0.139.0"));
    assert!(codex.compatible("0.140.0"));
    let pi = catalog.runtime("pi").unwrap();
    assert!(pi.catch_all && pi.capabilities.isolated_user && pi.capabilities.compaction);
    assert_eq!(pi.capabilities.sign_in_status.check, "bot-key");
    let agy = catalog.resolve("agy").unwrap();
    assert_eq!(agy.runtime, "antigravity");
    assert_eq!(agy.bin_relative(), "bin/agy");
    assert!(agy.install.read_only && agy.capabilities.readiness);
    assert_eq!(catalog.iter().filter(|s| s.install.read_only).count(), 1);
    assert!(agy.capabilities.mcp_transports.is_empty());
    assert_eq!(agy.env["AGY_CLI_DISABLE_AUTO_UPDATE"], "true");
    assert_eq!(agy.env.len(), 4);
    let login = agy.login.as_ref().unwrap();
    assert!(login.terminal && login.connect.iter().any(|a| a == "{home}"));
    assert!(login.files.contains(&login.connect_file));
    let bytes = fs::read(dir.join("antigravity-install-v1.sh"))?;
    assert_eq!(
        agy.install.sha256.as_ref().unwrap().as_str().unwrap(),
        format!("{:x}", Sha256::digest(bytes))
    );
    assert!(catalog.resolve("unknown").is_none());
    Ok(())
}

#[test]
fn catalog_rejects_colliding_claims_and_bad_names() -> Result<()> {
    let first = ("demo.toml".to_string(), HARNESS.to_string());
    let second = HARNESS.replace("demo", "second").replace("fake", "pi");
    let pair = |data: String| Catalog::parse([first.clone(), ("second.toml".into(), data)]);
    let both = pair(second.clone())?;
    assert_eq!(both.iter().count(), 2);
    assert_eq!(
        both.wanted(
            &["fake"],
            &["pi"],
            &BTreeMap::from([("demo".into(), false), ("second".into(), false)])
        ),
        BTreeSet::from(["demo"])
    );
    assert_eq!(
        both.wanted(&[], &[], &BTreeMap::from([("second".into(), true)])),
        BTreeSet::from(["second"])
    );
    assert!(pair(second.replace("second-cli", "demo-cli")).is_err());
    assert!(pair(second.replace("pi", "fake")).is_err());
    assert!(pair(format!("{second}\nruntime='fake'")).is_err());
    assert!(Catalog::parse([("nope.toml".into(), HARNESS.to_string())]).is_err());
    assert!(
        Catalog::parse([
            ("demo.toml".into(), format!("{HARNESS}\ncatch_all=true")),
            ("second.toml".into(), format!("{second}\ncatch_all=true"))
        ])
        .is_err()
    );
    Ok(())
}

#[test]
fn schema_defaults_and_negative_corpus() -> Result<()> {
    let basic = spec("")?;
    assert_eq!(basic.runtime, "fake");
    assert!(basic.capabilities.readiness && basic.capabilities.resume_after_interrupt);
    assert!(!basic.capabilities.steer);
    assert_eq!(basic.capabilities.sign_in_status.check, "none");
    assert_eq!(basic.update.policy, "latest");
    assert_eq!(basic.version.args, ["--version"]);
    assert_eq!(
        spec("[install]\nmethod='pip'\npackage='demo'")?.bin_relative(),
        "venv/bin/demo-cli"
    );
    assert_eq!(spec("[update]\npolicy='pinned'\npin=12")?.update.pin, "12");
    for (old, new) in [
        ("demo-cli", "../cli"),
        ("fake", "other"),
        ("example", "12"),
        ("Demo", "  "),
        ("\"example\"", "\"a\", \"a\""),
    ] {
        assert!(Harness::parse(&HARNESS.replace(old, new)).is_err());
    }
    for bad in [
        "runtime='A/B'",
        "[variants.other]",
        "[env]\nLOW=1",
        "[env]\nlower='x'",
        "[install]\nmethod='apt'",
        "[install]\npackage='demo'",
        "[install]\nmethod='npm'\npackage='@scope/../x'",
        "[install]\nmethod='binary'\nurl='https://example.invalid/cli'",
        "[install]\nmethod='binary'\nurl='https://example.invalid/cli'\nsha256.linux='short'",
        "[install]\nmethod='script'\nurl='https://example.invalid'\nprefix_env='HOME'\nbin='../bad'",
        "[install]\nmethod='npm'\npackage='a'\nlatest_url='https://example.invalid'\nlatest_pattern='(a)(b)'",
        "[install]\nmethod='npm'\npackage='a'\nread_only='yes'",
        "[auth]\nmethods=['api-key']",
        "[auth]\nmethods=['device-code']",
        "[auth]\nmethods=['unknown']",
        "[login]\ncommand=['login']",
        "[update]\npolicy='pinned'",
        "[update]\npolicy='daily'",
        "[capabilities]\ncompactoin=true",
        "[capabilities]\nreadiness=1",
        "[capabilities]\nmcp_transports=['ftp']",
        "[capabilities]\nprofile_dirs=['']",
        "[capabilities]\nmodel_report='unknown'",
        "[capabilities]\naccount='invalid'",
        "[capabilities.sign_in_status]\ncheck='api'",
        "[capabilities.sign_in_status]\ntimeout_s=0",
        "[capabilities.sign_in_status]\ntypo=true",
        "[version]\nminimum='2.1'",
        "[version]\npattern='[bad'",
        "[version]\npattern='no-group'",
        "[version]\nargs=['']",
    ] {
        assert!(spec(bad).is_err(), "accepted {bad}");
    }
    let binary = format!(
        "[install]\nmethod='binary'\nurl='https://example.invalid/cli'\nsha256.linux='{}'",
        "a".repeat(64)
    );
    assert_eq!(spec(&binary)?.bin_relative(), "bin/demo-cli");
    Ok(())
}

#[test]
fn login_paths_and_destinations_are_constrained() -> Result<()> {
    let login = |tail: &str| {
        spec(&format!(
            "[auth]\nmethods=['subscription']\n[login]\ncommand=['login']\n{tail}"
        ))
    };
    for path in [
        "",
        "/outside",
        "../other",
        "d/../../other",
        "d//file",
        "d/",
        "d/./file",
        "C:\\other",
    ] {
        assert!(login(&format!("files=['{path}']")).is_err(), "{path}");
    }
    for bad in [
        "logout=['logout']",
        "files=['state']\nseed=['other']",
        "connect=['init']",
        "files=['state']\nconnect=['init']\nconnect_token='prefix'\nconnect_file='state'",
        "connect=['init']\nconnect_file='missing'",
    ] {
        assert!(login(bad).is_err(), "{bad}");
    }
    let valid = login(
        "files=['d/state','cache']\nseed=['d/state']\nconnect=['init']\nconnect_file='cache'",
    )?;
    assert_eq!(valid.login.unwrap().seed, ["d/state"]);
    Ok(())
}

#[test]
fn strict_rules_fuzzy_probes_and_fallback_selection() -> Result<()> {
    let h = spec(
        "[version]\nminimum='2.1.74'\nbroken=[' >=2.1.300  <2.1.302 ', '2.1.305', '=2.1.304']",
    )?;
    assert_eq!(version_key("v2026.01.02-rc.4+build.8"), [2026, 1, 2]);
    assert_eq!(version_key("2.1.300+metadata9"), [2, 1, 300]);
    assert!(newer("2.1.300", "2.1.99"));
    assert!(!newer("2.1.9", "2.1.10"));
    assert!(!newer("2.1.301", ""));
    assert_eq!(
        h.probe_version(true, "tool v2.1.299 (test)"),
        Some("2.1.299")
    );
    assert_eq!(h.probe_version(false, "tool 2.1.299"), None);
    assert_eq!(h.probe_version(true, "unreadable"), None);
    assert_eq!(h.problem("unknown"), None);
    assert!(!h.compatible("unknown"));
    assert_eq!(
        h.problem("2.1.73").unwrap(),
        "Demo 2.1.73 is older than 2.1.74, the oldest Tico supports; update it"
    );
    assert_eq!(
        h.held("2.1.300", "2.1.299").unwrap(),
        "Demo 2.1.300 is a known-broken release (>=2.1.300 <2.1.302); staying on 2.1.299"
    );
    assert!(h.held("2.1.302", "2.1.299").is_none());
    for v in ["2.1.74", "2.1.299", "v2.1.302", "2.1.3050"] {
        assert!(h.compatible(v), "{v}");
        assert!(h.problem(v).is_none());
    }
    for v in ["2.1.300", "v2.1.301-beta", "2.1.304", "2.1.305"] {
        assert!(!h.compatible(v), "{v}");
        assert!(h.problem(v).unwrap().contains("known-broken"));
    }
    let listed = [
        "2.1.1",
        "2.1.302",
        "2.1.303-beta",
        "2.1.303+5",
        "2.1.304",
        "2.1.305",
        "2.1.306",
    ]
    .map(String::from);
    assert_eq!(
        h.version.newest_allowed(&listed, "2.1.305"),
        Some("2.1.302")
    );
    assert_eq!(h.version.newest_allowed(&listed, "2.1.302"), None);
    let more = spec("[version]\nbroken=['>2.0.0 <=2.0.2']")?;
    assert!(more.compatible("2.0.0"));
    assert!(!more.compatible("2.0.2"));
    for bad in [
        "",
        "   ",
        "~1.2.3",
        "2.1",
        "2.1.0-beta",
        ">=2.1.x",
        "latest",
        "1.2.3 || 2.3.4",
        "1..4",
        "==1.0.0",
    ] {
        assert!(
            spec(&format!("[version]\nbroken=['{bad}']")).is_err(),
            "{bad}"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn discovery_and_idle_reports_do_not_run_the_fixture() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let own = root.path().join("managed");
    let path = root.path().join("outside");
    fs::create_dir(&own)?;
    fs::create_dir(&path)?;
    let h = spec("[version]\nminimum='1.0.0'\nbroken=['2.0.0']")?;
    let dirs = [own.clone(), path.clone(), own.clone()];
    assert_eq!(search_path(&dirs, &own, false), [path.clone(), own.clone()]);
    assert_eq!(search_path(&dirs, &own, true), [own.clone(), path.clone()]);
    let local = path.join(&h.executable);
    let managed = own.join(&h.executable);
    fs::write(&local, "inert text")?;
    fs::set_permissions(&local, fs::Permissions::from_mode(0o600))?;
    fs::create_dir(&managed)?;
    assert_eq!(h.locate(&dirs, &own, false), None);
    let runtime = json!({"authenticated":"rejected","goals":true,"commands":[{"name":"demo"}],"private":"ignored"});
    let missing = h.report(ToolStatus::default(), &runtime);
    assert_eq!(missing["authenticated"], "missing");
    assert_eq!(missing["installed"], false);
    fs::set_permissions(&local, fs::Permissions::from_mode(0o700))?;
    assert_eq!(h.locate(&dirs, &own, true).unwrap().path, local);
    fs::remove_dir(&managed)?;
    fs::write(&managed, "another inert file")?;
    fs::set_permissions(&managed, fs::Permissions::from_mode(0o700))?;
    let external = h.locate(&dirs, &own, false).unwrap();
    assert!(!external.managed);
    assert_eq!(external.path, local);
    let located = h.locate(&dirs, &own, true).unwrap();
    assert!(located.managed);
    assert_eq!(located.path, managed);
    let status = |version, latest| {
        h.report(
            ToolStatus {
                location: Some(&located),
                installed_version: version,
                latest,
                wanted: true,
            },
            &runtime,
        )
    };
    let held = status("1.3.0", "2.0.0");
    assert_eq!(held["source"], "tools");
    assert_eq!(held["authenticated"], "failed");
    assert_eq!(held["update_available"], false);
    assert_eq!(held["wanted"], true);
    assert_eq!(held["commands"], runtime["commands"]);
    assert!(held.get("private").is_none() && held.get("path").is_none());
    assert!(held["detail"].as_str().unwrap().contains("staying on"));
    assert!(
        status("0.9.0", "2.0.0")["detail"]
            .as_str()
            .unwrap()
            .contains("older than")
    );
    assert_eq!(status("1.3.0", "2.0.1")["update_available"], true);
    let outside = h.report(
        ToolStatus {
            location: Some(&external),
            installed_version: "1.3.0",
            latest: "2.0.1",
            wanted: false,
        },
        &Value::Null,
    );
    assert_eq!(outside["authenticated"], "unknown");
    assert_eq!(outside["source"], "path");
    assert_eq!(outside["update_available"], false);
    Ok(())
}
