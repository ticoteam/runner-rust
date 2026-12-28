//! Old instruction files in repositories that exist only for one test. Each
//! origin is a bare repository in the same temporary directory.
#![cfg(unix)]
use anyhow::{Context as _, Result, ensure};
use runner_rust::host_readiness::{
    Context, HostReadiness, MIGRATION_SUBJECT, Migration, migrate, publish,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const BEGIN: &str = "<!-- tico:standing";
const END: &str = "<!-- /tico:standing -->";

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "user.name=Fixture"])
        .args(["-c", "user.email=fixture@example.invalid"])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    ensure!(output.status.success(), "fixture Git {} failed", args[0]);
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

struct Lab {
    temp: tempfile::TempDir,
    origin: PathBuf,
    /// The path that readiness expects for `fixtures/bot`.
    bot: PathBuf,
}

impl Lab {
    /// Publish the files to a bare origin, then make the bot's checkout.
    fn new(files: &[(&str, &str)], links: &[(&str, &str)]) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let origin = root.join("origin.git");
        let seed = root.join("seed");
        let repos = root.join("jobs/workspace/repos");
        let bot = repos.join("fixtures__bot");
        for path in [&origin, &seed, &repos] {
            fs::create_dir_all(path)?;
        }
        git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
        git(&seed, &["init", "-q", "-b", "main"])?;
        for (name, text) in files {
            let path = seed.join(name);
            fs::create_dir_all(path.parent().context("missing parent")?)?;
            fs::write(path, text)?;
        }
        for (name, target) in links {
            symlink(target, seed.join(name))?;
        }
        git(&seed, &["add", "-A"])?;
        git(&seed, &["commit", "-qm", "start"])?;
        let source = origin.to_str().context("fixture path")?;
        git(&seed, &["push", "-q", source, "main"])?;
        git(&repos, &["clone", "-q", source, "fixtures__bot"])?;
        Ok(Self { temp, origin, bot })
    }

    fn root(&self) -> &Path {
        self.temp.path()
    }

    async fn migrate(&self) -> Result<Migration> {
        migrate(self.root(), &self.bot, false).await
    }

    async fn moved(&self) -> Result<String> {
        match self.migrate().await? {
            Migration::Committed(id) => {
                assert_eq!(id, self.head()?);
                assert_eq!(self.status()?, "");
                Ok(id)
            }
            other => anyhow::bail!("expected a commit, got {other:?}"),
        }
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        git(&self.bot, args)
    }

    fn head(&self) -> Result<String> {
        self.git(&["rev-parse", "HEAD"])
    }

    fn status(&self) -> Result<String> {
        self.git(&["status", "--porcelain", "--untracked-files=all"])
    }

    fn read(&self, name: &str) -> Result<String> {
        Ok(fs::read_to_string(self.bot.join(name))?)
    }

    fn write(&self, name: &str, text: &str) -> Result<()> {
        Ok(fs::write(self.bot.join(name), text)?)
    }

    fn missing(&self, name: &str) -> bool {
        self.bot.join(name).symlink_metadata().is_err()
    }

    fn published(&self) -> Result<String> {
        git(&self.origin, &["rev-parse", "main"])
    }
}

#[tokio::test]
async fn existing_instruction_files_fold_into_one() -> Result<()> {
    let pointer = "Read AGENT.md for this bot's instructions.\n";
    for (own, kept) in [(pointer, false), ("Reply to reviews daily.\n", true)] {
        let files = [
            ("AGENT.md", "# Reviews\n"),
            ("AGENTS.md", own),
            ("CLAUDE.md", pointer),
        ];
        let lab = Lab::new(&files, &[])?;
        lab.moved().await?;
        let text = lab.read("AGENTS.md")?;
        assert!(text.starts_with("# Reviews\n"));
        assert_eq!(text.contains(own), kept);
        assert!(!text.contains("AGENT.md"));
        let names = lab.git(&["ls-tree", "--name-only", "HEAD"])?;
        assert_eq!(names, "AGENTS.md");
        assert_eq!(lab.migrate().await?, Migration::Current);
    }
    // A CLAUDE.md with rules of its own is not a pointer.
    let files = [("AGENT.md", "# Reviews\n"), ("CLAUDE.md", "Be brief.\n")];
    let lab = Lab::new(&files, &[])?;
    lab.moved().await?;
    assert_eq!(lab.read("CLAUDE.md")?, "Be brief.\n");
    Ok(())
}

#[tokio::test]
async fn legacy_repository_moves_in_one_published_commit() -> Result<()> {
    let files = [
        ("AGENT.md", "# Ops\n"),
        ("state.md", "Release is waiting.\n"),
        ("memory/archive/state.md", "Earlier note.\n"),
    ];
    let lab = Lab::new(&files, &[])?;
    let before = lab.head()?;
    let id = lab.moved().await?;
    assert_eq!(lab.git(&["rev-parse", "HEAD^"])?, before);
    assert_eq!(lab.git(&["log", "-1", "--format=%s"])?, MIGRATION_SUBJECT);
    assert!(lab.missing("AGENT.md") && lab.missing("state.md"));
    let text = lab.read("AGENTS.md")?;
    assert!(text.starts_with("# Ops\n") && text.contains(BEGIN));
    assert_eq!(
        lab.read("memory/archive/state.md")?,
        "Earlier note.\n\n\nRelease is waiting.\n"
    );

    // The commit stays local until publication is requested.
    assert_eq!(lab.published()?, before);
    assert_eq!(publish(lab.root(), &lab.bot).await?, Some(id.clone()));
    assert_eq!(lab.published()?, id);
    assert_eq!(publish(lab.root(), &lab.bot).await?, None);
    assert_eq!(lab.migrate().await?, Migration::Current);
    assert_eq!(lab.head()?, id);
    Ok(())
}

#[tokio::test]
async fn retired_status_steps_change_before_and_after_the_move() -> Result<()> {
    let old = "# Builder\n\n1. Read `state.md`, then the task.\n2. Rewrite `state.md`,\n   and commit.\n\nThe wiki has a copy of state.md.\n";
    for name in ["AGENT.md", "AGENTS.md"] {
        let lab = Lab::new(&[(name, old), ("state.md", "Working.\n")], &[])?;
        let before = lab.head()?;
        lab.moved().await?;
        let text = lab.read("AGENTS.md")?;
        assert!(text.contains("1. Read the task.\n"));
        assert!(text.contains("2. Note progress on the task,\n   and commit.\n"));
        assert!(text.contains("The wiki has a copy of state.md.\n"));
        assert_eq!(text.matches("state.md").count(), 1);
        assert_eq!(lab.git(&["rev-parse", "HEAD^"])?, before);
        assert_eq!(lab.read("memory/archive/state.md")?, "Working.\n");
        assert_eq!(lab.migrate().await?, Migration::Current);
    }
    Ok(())
}

#[tokio::test]
async fn template_links_become_one_regular_file() -> Result<()> {
    let links = [("AGENTS.md", "AGENT.md"), ("CLAUDE.md", "AGENT.md")];
    let lab = Lab::new(&[("AGENT.md", "# Ops\n")], &links)?;
    lab.moved().await?;
    assert!(lab.bot.join("AGENTS.md").symlink_metadata()?.is_file());
    assert!(lab.read("AGENTS.md")?.starts_with("# Ops\n"));
    assert!(lab.missing("AGENT.md") && lab.missing("CLAUDE.md"));
    let names = lab.git(&["ls-tree", "--name-only", "HEAD"])?;
    assert_eq!(names, "AGENTS.md");
    Ok(())
}

#[tokio::test]
async fn managed_section_is_replaced_in_place() -> Result<()> {
    let text = format!("# Ops\n\n{BEGIN} (old words) -->\nold rule\n{END}\n\n## After\n");
    let lab = Lab::new(&[("AGENTS.md", text.as_str())], &[])?;
    lab.moved().await?;
    let changed = lab.read("AGENTS.md")?;
    assert!(changed.starts_with("# Ops\n\n<!-- tico:standing"));
    assert!(changed.ends_with(&format!("{END}\n\n## After\n")));
    assert!(!changed.contains("old rule"));
    assert_eq!(changed.matches(BEGIN).count(), 1);
    // The other variant differs only inside the section.
    let stateless = migrate(lab.root(), &lab.bot, true).await?;
    assert!(matches!(stateless, Migration::Committed(_)));
    assert_ne!(lab.read("AGENTS.md")?, changed);
    Ok(())
}

#[tokio::test]
async fn unrelated_links_are_neither_read_nor_replaced() -> Result<()> {
    for (files, link) in [
        (vec![("rules.md", "secret")], "AGENTS.md"),
        (vec![("rules.md", "secret")], "AGENT.md"),
        (
            vec![("AGENT.md", "# Ops\n"), ("rules.md", "secret")],
            "AGENTS.md",
        ),
    ] {
        let lab = Lab::new(&files, &[(link, "rules.md")])?;
        let head = lab.head()?;
        assert!(matches!(lab.migrate().await?, Migration::Kept(_)));
        assert_eq!(fs::read_link(lab.bot.join(link))?, Path::new("rules.md"));
        assert_eq!((lab.head()?, lab.status()?), (head, String::new()));
    }
    // The archive cannot lead out of the checkout either.
    let files = [("AGENT.md", "# Ops\n"), ("state.md", "note\n")];
    let lab = Lab::new(&files, &[("memory", "../outside")])?;
    fs::create_dir(lab.bot.with_file_name("outside"))?;
    assert!(lab.migrate().await.is_err());
    assert_eq!(lab.status()?, "");
    assert_eq!(fs::read_dir(lab.bot.with_file_name("outside"))?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn only_checkouts_in_the_temporary_root_are_changed() -> Result<()> {
    let lab = Lab::new(&[("AGENT.md", "# Ops\n")], &[])?;
    let plain = lab.root().join("plain");
    fs::create_dir(&plain)?;
    fs::write(plain.join("AGENT.md"), "# Plain\n")?;
    let kept = migrate(lab.root(), &plain, false).await?;
    assert!(matches!(kept, Migration::Kept(_)));
    assert!(plain.join("AGENT.md").is_file());

    let elsewhere = tempfile::tempdir()?;
    assert!(migrate(elsewhere.path(), &lab.bot, false).await.is_err());
    assert_eq!(lab.read("AGENT.md")?, "# Ops\n");

    // A linked worktree has a .git file. Its base is not touched.
    lab.git(&["worktree", "add", "-q", "-b", "task", "../../task"])?;
    let task = lab.root().join("jobs/workspace/task");
    assert!(task.join(".git").is_file());
    let moved = migrate(lab.root(), &task, false).await?;
    assert!(matches!(moved, Migration::Committed(_)));
    assert!(task.join("AGENTS.md").is_file() && !task.join("AGENT.md").exists());
    assert_eq!(lab.read("AGENT.md")?, "# Ops\n");
    Ok(())
}

#[tokio::test]
async fn readiness_reports_the_old_name_without_moving_it() -> Result<()> {
    let files = [("AGENT.md", "# Ops\n"), ("state.md", "note\n")];
    let lab = Lab::new(&files, &[])?;
    let head = lab.head()?;
    let rows = json!([{"bot":"bot","config":{"repo":"fixtures/bot"}}]);
    let mut body = json!({"readiness":{"bots":{"bot":{"repository_present":true}}}});
    let mut host = HostReadiness::default();
    for _ in 0..2 {
        let context = Context {
            store: lab.root(),
            assignments: &rows,
            integrations: &Value::Null,
            features: None,
        };
        host.report(context, &mut body).await?;
    }
    assert_eq!(body["agent_instructions"]["bot"], "# Ops\n");
    let row = &body["readiness"]["bots"]["bot"];
    assert_eq!(row["repository_revision"], json!(head));
    assert_eq!((lab.head()?, lab.status()?), (head, String::new()));
    assert!(lab.missing("AGENTS.md") && !lab.missing("AGENT.md"));
    Ok(())
}

#[tokio::test]
async fn refused_and_failed_commits_restore_every_file() -> Result<()> {
    let files = [
        ("AGENT.md", "# Ops\n"),
        ("state.md", "note\n"),
        ("code.txt", "base\n"),
    ];
    let lab = Lab::new(&files, &[("CLAUDE.md", "AGENT.md")])?;
    let head = lab.head()?;
    lab.write("code.txt", "staged\n")?;
    lab.git(&["add", "code.txt"])?;
    lab.write("AGENT.md", "# Ops\n\nLocal edit.\n")?;
    let before = lab.status()?;

    // The branch lock is noticed only when Git commits. The other marker
    // stops the move before it writes.
    for name in [".git/refs/heads/main.lock", ".git/MERGE_HEAD"] {
        let marker = lab.bot.join(name);
        fs::write(&marker, "")?;
        assert!(lab.migrate().await.is_err());
        fs::remove_file(marker)?;
        assert_eq!((lab.head()?, lab.status()?), (head.clone(), before.clone()));
        assert_eq!(lab.read("AGENT.md")?, "# Ops\n\nLocal edit.\n");
        assert_eq!(lab.read("state.md")?, "note\n");
        let link = fs::read_link(lab.bot.join("CLAUDE.md"))?;
        assert_eq!(link, Path::new("AGENT.md"));
        assert!(lab.missing("AGENTS.md"));
    }

    let moved = lab.migrate().await?;
    assert!(matches!(moved, Migration::Committed(_)));
    assert!(lab.read("AGENTS.md")?.contains("Local edit."));
    // Unrelated staged work is still staged and not in the commit.
    assert_eq!(lab.status()?, "M  code.txt");
    assert_eq!(lab.git(&["show", "HEAD:code.txt"])?, "base");
    Ok(())
}

#[tokio::test]
async fn interrupted_move_finishes_without_repeating_text() -> Result<()> {
    let files = [("AGENT.md", "# Ops\n"), ("state.md", "note\n")];
    let lab = Lab::new(&files, &[])?;
    lab.moved().await?;
    let text = lab.read("AGENTS.md")?;
    // Recreate a stop after both new files were written.
    lab.git(&["reset", "-q", "--hard", "HEAD^"])?;
    fs::create_dir_all(lab.bot.join("memory/archive"))?;
    lab.write("AGENTS.md", &text)?;
    lab.write("memory/archive/state.md", "note\n")?;
    lab.moved().await?;
    assert_eq!(lab.read("AGENTS.md")?, text);
    assert_eq!(lab.read("memory/archive/state.md")?, "note\n");
    assert!(lab.missing("AGENT.md") && lab.missing("state.md"));
    Ok(())
}

#[tokio::test]
async fn publication_refuses_other_work_and_other_destinations() -> Result<()> {
    let lab = Lab::new(&[("AGENT.md", "# Ops\n")], &[])?;
    let start = lab.published()?;
    let outside = tempfile::tempdir()?;
    git(outside.path(), &["init", "-q", "--bare", "-b", "main"])?;
    lab.moved().await?;
    let original = lab.git(&["remote", "get-url", "origin"])?;
    for address in [
        outside.path().to_str().context("fixture path")?,
        "https://example.invalid/team/bot.git",
    ] {
        lab.git(&["remote", "set-url", "origin", address])?;
        assert!(publish(lab.root(), &lab.bot).await.is_err());
    }
    assert!(git(outside.path(), &["rev-parse", "--verify", "main"]).is_err());
    lab.git(&["remote", "set-url", "origin", &original])?;

    // A local commit beside the migration has not been approved for sending.
    lab.write("draft", "local\n")?;
    lab.git(&["add", "draft"])?;
    lab.git(&["commit", "-qm", "draft"])?;
    assert!(publish(lab.root(), &lab.bot).await.is_err());
    assert_eq!(lab.published()?, start);
    lab.git(&["reset", "-q", "--hard", "HEAD^"])?;
    let id = lab.head()?;
    assert_eq!(publish(lab.root(), &lab.bot).await?, Some(id.clone()));
    assert_eq!(lab.published()?, id);
    Ok(())
}
