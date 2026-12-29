//! Version-gated Claude flags. Every version is supplied text, and the
//! executables are placeholder files that no test runs.
use runner_rust::providers::{Adapter, Effect, claude_models::VersionOutput};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    future::ready,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

const NEW: &str = "2.1.332 (Claude Code)";
const OLD: &str = "2.1.75 (Claude Code)";
const SETTINGS: &str = r#"{"showThinkingSummaries": true}"#;

fn adapter(version: &str, extra: Value) -> Adapter {
    let mut settings = json!({"bot":"acme","synthetic_integrations":{"claude_version":version}});
    for (key, value) in extra.as_object().unwrap() {
        settings[key] = value.clone();
    }
    Adapter::new("claude", settings).unwrap()
}

fn after(args: &[String], flag: &str) -> Option<String> {
    assert!(args.iter().filter(|arg| *arg == flag).count() <= 1);
    let at = args.iter().position(|arg| arg == flag)?;
    Some(args[at + 1].clone())
}

fn flag(version: &str, extra: Value, name: &str) -> Option<String> {
    after(&adapter(version, extra).args(), name)
}

fn frames(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn printed(stdout: &str) -> VersionOutput {
    VersionOutput {
        success: true,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn place(dir: &Path, name: &str, text: &str) -> PathBuf {
    let file = dir.join(name);
    fs::write(&file, text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    file
}

#[test]
fn model_and_effort_follow_the_installed_release() {
    let turn = json!({"model":"claude-haiku-5-5","effort":"xhigh"});
    for (version, effort) in [
        ("2.1.38 (Claude Code)", Some("xhigh")),
        ("2.1.326 (Claude Code)", Some("xhigh")),
        ("3.0.0 (Claude Code)", Some("xhigh")),
        ("2.1.37 (Claude Code)", None),
        ("2.0.999 (Claude Code)", None),
        ("2.1.999", None),
        ("", None),
    ] {
        let args = adapter(version, turn.clone()).args();
        assert_eq!(
            after(&args, "--model").as_deref(),
            Some("claude-haiku-5-5"),
            "{version:?}"
        );
        assert_eq!(after(&args, "--effort").as_deref(), effort, "{version:?}");
    }
}

#[test]
fn model_and_effort_values_are_normalized() {
    for (given, sent) in [
        (json!(" claude-opus-5 "), Some("claude-opus-5")),
        (json!("claude-opus-5-5[1m]"), Some("claude-opus-5-5[1m]")),
        (json!("gpt-5.4"), None),
        (json!("GPT-5.4"), None),
        (json!("default"), None),
        (json!("  "), None),
        (json!(null), None),
    ] {
        let sent_model = flag(NEW, json!({"model":given}), "--model");
        assert_eq!(sent_model.as_deref(), sent, "{given}");
    }
    for (given, sent) in [
        (json!("XHIGH"), Some("xhigh")),
        (json!(" Low "), Some("low")),
        (json!("max"), Some("max")),
        (json!("minimal"), None),
        (json!(""), None),
        (json!(null), None),
    ] {
        let sent_effort = flag(NEW, json!({"effort":given}), "--effort");
        assert_eq!(sent_effort.as_deref(), sent, "{given}");
    }
    let turn = json!({"effort":"low","reasoning_effort":"high"});
    assert_eq!(flag(NEW, turn, "--effort").as_deref(), Some("high"));
}

#[test]
fn thinking_summaries_need_a_release_with_the_flag() {
    for (version, display) in [
        ("2.1.94 (Claude Code)", Some("summarized")),
        (NEW, Some("summarized")),
        ("2.1.93 (Claude Code)", None),
        ("2.1.92 (Claude Code)", None),
        ("2.1.999", None),
    ] {
        let sent = flag(version, json!({}), "--thinking-display");
        assert_eq!(sent.as_deref(), display, "{version:?}");
    }
}

#[test]
fn only_new_and_forked_sessions_are_titled_with_the_bot_name() {
    let private = json!({"title":"private task"});
    let forked = json!({"fork_from":"old-session"});
    let resumed = json!({"thread_id":"saved-session"});
    for (version, title) in [
        (NEW, Some("Tico acme")),
        ("2.1.76 (Claude Code)", Some("Tico acme")),
        (OLD, None),
        ("2.1.999", None),
    ] {
        assert_eq!(
            flag(version, private.clone(), "--name").as_deref(),
            title,
            "{version:?}"
        );
        assert_eq!(
            flag(version, forked.clone(), "--name").as_deref(),
            title,
            "{version:?}"
        );
        assert_eq!(flag(version, resumed.clone(), "--name"), None);
    }
    let args = adapter(NEW, private).args();
    assert!(!args.iter().any(|arg| arg.contains("private task")));
    assert_eq!(flag(NEW, json!({"bot":" "}), "--name"), None);
}

#[test]
fn a_title_is_dropped_once_the_session_exists_and_returns_for_its_replacement() {
    let mut fresh = adapter(NEW, json!({}));
    fresh.begin("one");
    fresh.receive(json!({"type":"system","subtype":"init","session_id":"known"}));
    let args = fresh.args();
    assert_eq!(after(&args, "--resume").as_deref(), Some("known"));
    assert_eq!(after(&args, "--name"), None);

    let mut lost = adapter(NEW, json!({"thread_id":"gone"}));
    lost.begin("one");
    lost.receive(json!({"type":"result","subtype":"error_during_execution",
        "is_error":true,"num_turns":0,
        "errors":["No conversation found with session ID: gone"]}));
    lost.exit(1, "");
    let args = lost.claude_replacement().unwrap().args();
    assert_eq!(after(&args, "--name").as_deref(), Some("Tico acme"));
    assert_eq!(after(&args, "--session-id").as_deref(), Some("gone"));
}

#[test]
fn a_full_command_keeps_the_reference_flag_order() {
    let adapter = adapter(
        "2.1.354 (Claude Code)",
        json!({"model":"claude-opus-5-6","effort":"max","fork_from":"source"}),
    );
    let expected = [
        "-p",
        "--input-format",
        "stream-json",
        "--replay-user-messages",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--setting-sources",
        "project,local",
        "--strict-mcp-config",
        "--permission-mode",
        "bypassPermissions",
        "--disallowedTools",
        "AskUserQuestion",
        "--model",
        "claude-opus-5-6",
        "--effort",
        "max",
        "--thinking-display",
        "summarized",
        "--settings",
        SETTINGS,
        "--name",
        "Tico acme",
        "--resume",
        "source",
        "--fork-session",
        "--session-id",
        adapter.thread_id().unwrap(),
    ];
    assert_eq!(adapter.args(), expected);
}

#[test]
fn steering_needs_a_known_release_and_a_refusal_writes_nothing() {
    for (version, steers) in [
        ("2.1.296 (Claude Code)", true),
        ("op 2.30.0\n2.1.300 (Claude Code)", true),
        ("2.1.295 (Claude Code)", false),
        ("2.1.999", false),
        ("npx 10.9.2", false),
        ("", false),
    ] {
        let mut adapter = adapter(version, json!({}));
        assert_eq!(frames(adapter.begin("prompt")).len(), 1, "{version:?}");
        let sent = frames(adapter.steer("follow up"));
        assert_eq!(sent.len(), usize::from(steers), "{version:?}");
        if steers {
            assert_eq!(sent[0]["priority"], "next");
        }
        // A refused message must not leave the turn waiting for its echo.
        assert!(adapter.active());
        assert_eq!(frames(adapter.interrupt()).len(), 1);
    }
}

#[test]
fn an_absent_version_keeps_the_fixture_capabilities() {
    let bare = |extra: Value| Adapter::new("claude", extra).unwrap();
    let args = bare(json!({"bot":"acme","effort":"high"})).args();
    assert_eq!(after(&args, "--effort").as_deref(), Some("high"));
    assert_eq!(after(&args, "--thinking-display"), None);
    assert_eq!(after(&args, "--name"), None);
    let limited = json!({"effort":"high","supports_effort":false,"thinking_display":true});
    let args = bare(limited).args();
    assert_eq!(after(&args, "--effort"), None);
    assert!(after(&args, "--thinking-display").is_some());
    let mut steered = bare(json!({}));
    steered.begin("prompt");
    assert_eq!(frames(steered.steer("follow up")).len(), 1);

    // A recorded but unknown version is different from no record.
    let unknown = json!({"effort":"high","supports_effort":true,"thinking_display":true,
        "synthetic_integrations":{"claude_version":null}});
    let args = bare(unknown).args();
    assert_eq!(after(&args, "--effort"), None);
    assert_eq!(after(&args, "--thinking-display"), None);
}

#[tokio::test]
async fn launches_reuse_the_probed_version_without_another_reading() {
    let dir = tempfile::tempdir().unwrap();
    let file = place(dir.path(), "claude", "placeholder");
    let command = [file.to_str().unwrap().to_owned()];
    let cache = Adapter::claude_versions("");
    let output = cache
        .probe(
            &command,
            ready(printed("  2.1.300 (Claude Code)\n--autocompact\n")),
        )
        .await;
    assert_eq!(output, "2.1.300 (Claude Code)\n--autocompact");
    let reads = Cell::new(0);
    let read = |text: &str| {
        reads.set(reads.get() + 1);
        ready(printed(text))
    };
    for _ in 0..40 {
        assert_eq!(cache.launch(&command, || read(NEW)).await, output);
    }
    cache.probe(&command, ready(printed(NEW))).await;
    assert_eq!(cache.launch(&command, || read(OLD)).await, NEW);
    assert_eq!(reads.get(), 0);

    // Arguments belong to the key. A launcher can run another program.
    let other = [command[0].clone(), "wrapped".into()];
    assert_eq!(cache.launch(&other, || read(OLD)).await, OLD);
    assert_eq!(cache.launch(&other, || read(NEW)).await, OLD);
    assert_eq!(reads.get(), 1);
}

#[tokio::test]
async fn a_rollback_at_the_same_path_is_read_before_the_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let file = place(dir.path(), "claude", "the newer placeholder");
    // Find it by name, which also covers the injected search path.
    let command = ["claude".to_owned()];
    let cache = Adapter::claude_versions(dir.path());
    cache.probe(&command, ready(printed(NEW))).await;
    let before = cache.launch(&command, || ready(printed(OLD))).await;
    assert!(flag(&before, json!({}), "--name").is_some());

    fs::write(&file, "older").unwrap();
    let after = cache.launch(&command, || ready(printed(OLD))).await;
    assert_eq!(after, OLD);
    assert_eq!(flag(&after, json!({}), "--name"), None);
    assert_eq!(cache.launch(&command, || ready(printed(NEW))).await, OLD);
}

#[tokio::test]
async fn a_file_replaced_during_its_probe_never_keeps_the_old_version() {
    let dir = tempfile::tempdir().unwrap();
    let file = place(dir.path(), "claude", "the newer placeholder");
    let command = [file.to_str().unwrap().to_owned()];
    let cache = Adapter::claude_versions("");
    cache
        .probe(&command, async {
            fs::write(&file, "older").unwrap();
            printed(NEW)
        })
        .await;
    assert_eq!(cache.launch(&command, || ready(printed(OLD))).await, OLD);
}

#[tokio::test(start_paused = true)]
async fn a_slow_version_counts_until_twenty_seconds() {
    let cache = Adapter::claude_versions("");
    let slow = |seconds| async move {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        printed(NEW)
    };
    for (seconds, output) in [(6, NEW), (19, NEW), (21, "")] {
        let command = [format!("fixture-{seconds}")];
        assert_eq!(cache.launch(&command, || slow(seconds)).await, output);
    }
}

#[tokio::test]
async fn a_failed_probe_keeps_the_record_and_a_failed_launch_reading_is_not_repeated() {
    let cache = Adapter::claude_versions("");
    let command = ["absent".to_owned()];
    let failed = || {
        ready(VersionOutput {
            success: false,
            stdout: NEW.into(),
            stderr: String::new(),
        })
    };
    assert_eq!(cache.probe(&command, failed()).await, "");
    assert_eq!(cache.launch(&command, failed).await, "");
    assert_eq!(cache.launch(&command, || ready(printed(NEW))).await, "");
    let on_stderr = VersionOutput {
        success: true,
        stdout: String::new(),
        stderr: format!("{NEW}\n"),
    };
    assert_eq!(cache.probe(&command, ready(on_stderr)).await, NEW);
    assert_eq!(cache.probe(&command, failed()).await, "");
    assert_eq!(cache.launch(&command, failed).await, NEW);
}
