//! Instruction limits, checkout facts and trust over disposable checkouts.
use anyhow::{Result, ensure};
use runner_rust::host_readiness::{
    AGENT_ENTRIES, BODY_BYTES, Context, HostReadiness, MAIL_BYTES, MAIL_ENTRIES, Outcome,
};
use serde_json::{Map, Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};
use tempfile::TempDir;

struct Lab {
    store: TempDir,
    host: HostReadiness,
    rows: Vec<Value>,
}

impl Lab {
    fn new() -> Result<Self> {
        Ok(Self {
            store: tempfile::tempdir()?,
            host: HostReadiness::default(),
            rows: Vec::new(),
        })
    }

    fn base(&self, bot: &str) -> PathBuf {
        self.store
            .path()
            .join("jobs/workspace/repos")
            .join(format!("fixtures__{bot}"))
    }

    fn assign(&mut self, bot: &str) {
        self.rows.push(json!({
            "bot":bot, "mail_agent":true,
            "config":{"runtime":"codex","repo":format!("fixtures/{bot}")}
        }));
    }

    fn hosted(count: usize, text: &str) -> Result<Self> {
        let mut lab = Self::new()?;
        for n in 0..count {
            let bot = format!("bot{n:03}");
            fs::create_dir_all(lab.base(&bot))?;
            fs::write(lab.base(&bot).join("AGENTS.md"), text)?;
            lab.assign(&bot);
        }
        Ok(lab)
    }

    async fn report(&mut self, body: &mut Value) -> Result<Outcome> {
        let assignments = json!(self.rows);
        let context = Context {
            store: self.store.path(),
            assignments: &assignments,
            integrations: &Value::Null,
            features: None,
        };
        self.host.report(context, body).await
    }

    /// Compose a heartbeat, optionally have the hub accept it, and return it.
    async fn beat(&mut self, accept: bool) -> Result<(Value, bool)> {
        let mut body = json!({"readiness":{"bots":{}}});
        let outcome = self.report(&mut body).await?;
        if accept {
            self.host.acknowledge(&body["agent_instructions"]);
        }
        Ok((body, outcome.more))
    }
}

fn files<'a>(body: &'a Value, field: &str) -> &'a Map<String, Value> {
    body[field].as_object().unwrap()
}

/// Each entry inside the braces, plus its separating comma.
fn encoded(map: &Map<String, Value>) -> usize {
    map.iter()
        .map(|(bot, text)| json!({bot:text}).to_string().len() - "{}".len() + ",".len())
        .sum()
}

#[tokio::test]
async fn cold_start_spreads_files_and_clears_a_removed_one_once() -> Result<()> {
    let mut lab = Lab::hosted(150, "0123456789")?;
    let (first, more) = lab.beat(true).await?;
    assert_eq!(files(&first, "agent_instructions").len(), AGENT_ENTRIES);
    assert!(more);
    let (second, more) = lab.beat(true).await?;
    assert_eq!(files(&second, "agent_instructions").len(), 50);
    assert!(!more);
    assert!(
        files(&second, "agent_instructions")
            .keys()
            .all(|bot| !files(&first, "agent_instructions").contains_key(bot))
    );
    let (third, more) = lab.beat(true).await?;
    assert_eq!(third["agent_instructions"], json!({}));
    assert!(!more);
    // Mail remains a whole snapshot while the deltas are quiet.
    assert_eq!(
        third["mail_agent_instructions"],
        first["mail_agent_instructions"]
    );

    fs::remove_file(lab.base("bot007").join("AGENTS.md"))?;
    let (cleared, _) = lab.beat(true).await?;
    assert_eq!(cleared["agent_instructions"], json!({"bot007":""}));
    assert_eq!(cleared["mail_agent_instructions"]["bot007"], "");
    assert_eq!(lab.beat(true).await?.0["agent_instructions"], json!({}));
    Ok(())
}

#[tokio::test]
async fn deltas_use_the_room_left_by_the_body_and_mail_keeps_its_own_limits() -> Result<()> {
    let mut lab = Lab::hosted(30, &"#".repeat(50_000))?;
    // Eight bytes of quoted name, two quotes around the text, a colon and a comma.
    let one = 50_012;
    for (padding, count) in [(0, 24), (1_075_000, 3), (BODY_BYTES, 0)] {
        let mut body = json!({"readiness":{"padding":"x".repeat(padding)}});
        let outcome = lab.report(&mut body).await?;
        assert!(outcome.more);
        let mail = files(&body, "mail_agent_instructions");
        assert_eq!(mail.len(), MAIL_BYTES / one);
        assert_eq!(encoded(mail), mail.len() * one);
        assert_eq!(files(&body, "agent_instructions").len(), count);
        if count > 0 {
            assert!(serde_json::to_vec(&body)?.len() <= BODY_BYTES);
        }
    }

    let mut small = Lab::hosted(25, "0123456789")?;
    let mut body = json!({});
    let first = small.report(&mut body).await?;
    assert_eq!(files(&body, "mail_agent_instructions").len(), MAIL_ENTRIES);
    let left_out: Vec<_> = (20..25).map(|n| format!("bot{n:03}")).collect();
    assert_eq!(first.mail_omitted, left_out);
    let again = small.report(&mut json!({})).await?;
    assert!(again.mail_omitted.is_empty());
    Ok(())
}

#[tokio::test]
async fn escaped_bytes_count_and_oversized_files_do_not_block_others() -> Result<()> {
    let mut lab = Lab::hosted(4, &"\n".repeat(100_000))?;
    fs::write(lab.base("bot000").join("AGENTS.md"), "#".repeat(100_001))?;
    fs::write(lab.base("bot001").join("AGENTS.md"), b"caf\xff")?;
    let (body, more) = lab.beat(false).await?;
    let agents = files(&body, "agent_instructions");
    assert_eq!(
        agents.keys().collect::<Vec<_>>(),
        ["bot001", "bot002", "bot003"]
    );
    assert_eq!(agents["bot001"], "caf\u{fffd}");
    assert!(!more);
    // Each escaped newline takes two bytes. Raw sizes would admit five.
    let mut lines = Lab::hosted(5, &"\n".repeat(100_000))?;
    let (body, _) = lines.beat(false).await?;
    assert_eq!(files(&body, "mail_agent_instructions").len(), 2);
    Ok(())
}

#[tokio::test]
async fn only_accepted_versions_become_current() -> Result<()> {
    let mut lab = Lab::hosted(3, "first")?;
    let mut body = json!({});
    lab.report(&mut body).await?;
    // The hub took one file after a size refusal, then a post failed.
    lab.host.acknowledge(&json!({"bot001":"first"}));
    let (retry, _) = lab.beat(false).await?;
    assert_eq!(
        retry["agent_instructions"],
        json!({"bot000":"first","bot002":"first"})
    );
    let (retry, _) = lab.beat(true).await?;
    assert_eq!(files(&retry, "agent_instructions").len(), 2);

    // Same length, later write time.
    let path = lab.base("bot001").join("AGENTS.md");
    fs::write(&path, "other")?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(SystemTime::now() + Duration::from_secs(60))?;
    let (changed, _) = lab.beat(true).await?;
    assert_eq!(changed["agent_instructions"], json!({"bot001":"other"}));
    Ok(())
}

#[tokio::test]
async fn fixture_text_and_checkout_files_share_the_entry_limit() -> Result<()> {
    let mut lab = Lab::hosted(2, "file")?;
    lab.rows[1]["instructions"] = json!("fixture");
    let supplied: Map<_, _> = (0..AGENT_ENTRIES)
        .map(|n| (format!("fixed{n:03}"), json!("text")))
        .collect();
    let mut body = json!({"agent_instructions":supplied, "mail_agent_instructions":{"bot001":"x"}});
    let outcome = lab.report(&mut body).await?;
    assert!(outcome.more);
    assert_eq!(body["agent_instructions"], json!(supplied));
    assert_eq!(
        body["mail_agent_instructions"],
        json!({"bot000":"file","bot001":"x"})
    );
    let (next, more) = lab.beat(true).await?;
    assert_eq!(next["agent_instructions"], json!({"bot000":"file"}));
    assert!(!more);

    // Oversized fixture text also waits instead of breaking the whole body.
    let mut body = json!({"agent_instructions":{"a":"x","b":"y".repeat(BODY_BYTES)}});
    assert!(lab.report(&mut body).await?.more);
    assert_eq!(body["agent_instructions"], json!({"a":"x"}));
    Ok(())
}

#[tokio::test]
async fn absent_bases_are_unknown_until_seen_and_other_hosts_are_ignored() -> Result<()> {
    let mut lab = Lab::hosted(1, "current")?;
    lab.assign("later");
    for (bot, field, value) in [
        ("elsewhere", "assigned_here", false),
        ("guest", "burst_guest", true),
    ] {
        fs::create_dir_all(lab.base(bot))?;
        fs::write(lab.base(bot).join("AGENTS.md"), "not ours")?;
        lab.assign(bot);
        lab.rows.last_mut().unwrap()[field] = json!(value);
    }
    lab.rows
        .push(json!({"bot":"../bad","config":{"repo":"fixtures/bot000"}}));
    lab.rows.push(json!({"bot":"no-repo","config":{}}));
    let (body, _) = lab.beat(true).await?;
    assert_eq!(body["agent_instructions"], json!({"bot000":"current"}));
    assert_eq!(body["mail_agent_instructions"], json!({"bot000":"current"}));

    // The older name counts once the base exists.
    fs::create_dir_all(lab.base("later"))?;
    fs::write(lab.base("later").join("AGENT.md"), "older name")?;
    let (body, _) = lab.beat(true).await?;
    assert_eq!(body["agent_instructions"], json!({"later":"older name"}));

    fs::remove_dir_all(lab.base("later"))?;
    let (body, _) = lab.beat(true).await?;
    assert_eq!(body["agent_instructions"], json!({"later":""}));
    assert_eq!(lab.beat(true).await?.0["agent_instructions"], json!({}));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn linked_files_and_folders_never_supply_text() -> Result<()> {
    use std::os::unix::fs::symlink;
    let mut lab = Lab::hosted(1, "real")?;
    let outside = tempfile::tempdir()?;
    fs::write(outside.path().join("AGENTS.md"), "outside")?;
    fs::create_dir_all(lab.base("file"))?;
    symlink(
        outside.path().join("AGENTS.md"),
        lab.base("file").join("AGENTS.md"),
    )?;
    symlink(outside.path(), lab.base("folder"))?;
    lab.assign("file");
    lab.assign("folder");
    let (body, _) = lab.beat(false).await?;
    assert_eq!(
        body["agent_instructions"],
        json!({"bot000":"real","file":""})
    );
    Ok(())
}

fn git(directory: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(directory)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn rows_name_the_commit_and_whether_the_branch_has_an_upstream() -> Result<()> {
    let cases = [
        ("empty", false),
        ("local", false),
        ("tracking", true),
        ("detached", false),
        ("gone", false),
        ("supplied", true),
        ("bare-folder", false),
    ];
    let mut lab = Lab::new()?;
    let mut bots = Map::new();
    for (bot, _) in cases {
        let base = lab.base(bot);
        fs::create_dir_all(&base)?;
        fs::write(base.join("AGENTS.md"), "synthetic")?;
        lab.assign(bot);
        bots.insert(
            bot.into(),
            json!({"repository_present":true,"repository_revision":""}),
        );
        if bot == "bare-folder" {
            continue;
        }
        git(&base, &["init", "-q", "-b", "main"])?;
        if bot == "empty" {
            continue;
        }
        git(&base, &["commit", "-q", "--allow-empty", "-m", "first"])?;
        if bot == "local" {
            continue;
        }
        git(&base, &["remote", "add", "origin", "."])?;
        git(&base, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
        git(&base, &["branch", "-q", "--set-upstream-to=origin/main"])?;
        match bot {
            "detached" => git(&base, &["checkout", "-q", "--detach"])?,
            "gone" => git(&base, &["update-ref", "-d", "refs/remotes/origin/main"])?,
            _ => String::new(),
        };
    }
    lab.rows[5]["repository_revision"] = json!("observed");
    bots["supplied"]["repository_revision"] = json!("observed");
    // A row that reports no checkout keeps saying so.
    lab.rows
        .push(json!({"bot":"absent","config":{"repo":"fixtures/tracking"}}));
    bots.insert("absent".into(), json!({"repository_present":false}));

    let mut body = json!({"readiness":{"bots":bots}});
    lab.report(&mut body).await?;
    let rows = files(&body["readiness"], "bots");
    assert_eq!(rows.len(), cases.len() + 1);
    for (bot, tracked) in cases {
        let row = &rows[bot];
        match bot {
            "supplied" => {
                assert_eq!(row["repository_revision"], "observed");
                assert!(row.get("published").is_none());
            }
            "bare-folder" => {
                assert_eq!(row["repository_revision"], "");
                assert!(row.get("published").is_none());
            }
            _ => {
                let commit = if bot == "empty" {
                    String::new()
                } else {
                    git(&lab.base(bot), &["rev-parse", "HEAD"])?
                };
                assert_eq!(row["repository_revision"], commit, "{bot}");
                assert_eq!(row["published"], tracked, "{bot}");
            }
        }
    }
    assert_eq!(rows["absent"], json!({"repository_present":false}));
    Ok(())
}

#[tokio::test]
async fn trust_needs_a_group_machine_and_a_server_that_accepts_it() -> Result<()> {
    let store = tempfile::tempdir()?;
    let mut host = HostReadiness::default();
    let group = json!({"synthetic_machine":{"trust_group":true}});
    let plain = json!({});
    let takes = json!({"readiness_trust":true});
    let older = Value::Null;
    for (integrations, features, isolated, expected) in [
        (&group, None, false, false),
        (&group, Some(&takes), false, true),
        // A failed feature request keeps the last answer.
        (&group, None, false, true),
        (&group, Some(&takes), true, false),
        (&plain, Some(&takes), false, false),
        // An answer without the feature withdraws it.
        (&group, Some(&older), false, false),
        (&group, None, false, false),
    ] {
        let mut body = json!({"readiness":{"isolated":isolated}});
        let context = Context {
            store: store.path(),
            assignments: &Value::Null,
            integrations,
            features,
        };
        host.report(context, &mut body).await?;
        let readiness = &body["readiness"];
        assert_eq!(readiness["isolated"], isolated);
        assert_eq!(readiness.get("trust").is_some(), expected);
        if expected {
            assert_eq!(readiness["trust"], "cloud_machine");
        }
    }
    Ok(())
}
