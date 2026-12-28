//! Inspect a cleared fixture command directly. No process or relay is started.
use runner_rust::integrations::Lease;
use runner_rust::providers::Adapter;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use tokio::process::Command;

const MEMORY: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";
const WINDOW: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
const BASE: &str = r#"{"showThinkingSummaries": true}"#;

struct Launch {
    args: Vec<String>,
    env: BTreeMap<String, String>,
    thread: String,
}

fn prepare(runtime: &str, config: Value, inherited: &[(&str, &str)]) -> Launch {
    let mut adapter = Adapter::new(runtime, config).unwrap();
    let mut cmd = Command::new("fixture");
    cmd.env_clear().envs(inherited.iter().copied());
    adapter
        .configure_mcp(runtime, &Lease::default(), Path::new("."), &mut cmd)
        .unwrap();
    cmd.args(adapter.args());
    let command = cmd.as_std();
    Launch {
        args: command
            .get_args()
            .map(|s| s.to_str().unwrap().to_owned())
            .collect(),
        env: command
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v?.to_str()?.to_owned())))
            .collect(),
        thread: adapter.thread_id().unwrap_or_default().to_owned(),
    }
}

fn assert_args(launch: &Launch, tail: &[&str]) {
    let mut expected = vec![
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
    ];
    expected.extend_from_slice(tail);
    assert_eq!(launch.args, expected);
}

#[test]
fn stateless_turn_disables_memory_and_omits_default_style() {
    for config in [
        json!({}),
        json!({"output_style":null}),
        json!({"output_style":"  dEFault  ", "memory_dir":" "}),
        json!({"output_style":"\t", "memory_dir":null}),
        json!({"output_style":3, "memory_dir":false}),
    ] {
        let launch = prepare("claude", config, &[(MEMORY, "0")]);
        assert!(!launch.thread.is_empty());
        assert_args(
            &launch,
            &["--settings", BASE, "--session-id", &launch.thread],
        );
        assert_eq!(
            launch.env,
            BTreeMap::from([
                (MEMORY.into(), "1".into()),
                ("ENABLE_CLAUDEAI_MCP_SERVERS".into(), "false".into()),
                ("ENABLE_TOOL_SEARCH".into(), "true".into()),
            ])
        );
    }
}

#[test]
fn resumed_turn_combines_style_memory_and_summaries_with_environment_window() {
    let launch = prepare(
        "claude-code",
        json!({
            "thread_id":"existing", "model":"claude-opus-5-5[1m]",
            "add_dirs":["extra files"], "thinking_display":true,
            "reasoning_effort":"HIGH", "memory_dir":"checkout/memory/claude",
            "output_style":"  Brief \"résumé\"  ", "compact_at":400_000
        }),
        &[(MEMORY, "1"), (WINDOW, "150000")],
    );
    assert_args(
        &launch,
        &[
            "--add-dir",
            "extra files",
            "--model",
            "claude-opus-5-5[1m]",
            "--effort",
            "high",
            "--thinking-display",
            "summarized",
            "--settings",
            r#"{"showThinkingSummaries": true, "autoMemoryDirectory": "checkout/memory/claude", "outputStyle": "Brief \"résumé\""}"#,
            "--resume",
            "existing",
        ],
    );
    assert_eq!(
        launch.env,
        BTreeMap::from([
            (WINDOW.into(), "400000".into()),
            ("ENABLE_CLAUDEAI_MCP_SERVERS".into(), "false".into()),
            ("ENABLE_TOOL_SEARCH".into(), "true".into()),
            ("MCP_CONNECTION_NONBLOCKING".into(), "0".into()),
        ])
    );
}

#[test]
fn memory_and_style_are_independent_on_fork() {
    for (config, settings, disabled) in [
        (
            json!({"fork_from":"source", "memory_dir":"repo/my notes"}),
            r#"{"showThinkingSummaries": true, "autoMemoryDirectory": "repo/my notes"}"#,
            None,
        ),
        (
            json!({"fork_from":"source", "output_style":"Concise"}),
            r#"{"showThinkingSummaries": true, "outputStyle": "Concise"}"#,
            Some("1"),
        ),
    ] {
        let launch = prepare("claude", config, &[]);
        assert_args(
            &launch,
            &[
                "--settings",
                settings,
                "--resume",
                "source",
                "--fork-session",
                "--session-id",
                &launch.thread,
            ],
        );
        assert_eq!(launch.env.get(MEMORY).map(String::as_str), disabled);
    }
}

#[test]
fn compact_at_only_overrides_the_environment_for_positive_counts() {
    for (value, expected) in [
        (json!(300_000), "300000"),
        (json!(" +0150000 "), "150000"),
        (json!(42.875), "42"),
        (json!(true), "1"),
        (json!(9_007_199_254_740_993_i64), "9007199254740993"),
    ] {
        let launch = prepare("claude", json!({"compact_at": value}), &[]);
        assert_eq!(launch.env[WINDOW], expected);
        assert_args(
            &launch,
            &["--settings", BASE, "--session-id", &launch.thread],
        );
    }
    for value in [
        json!(null),
        json!(0),
        json!(-1),
        json!(0.99),
        json!(false),
        json!(""),
        json!("auto"),
        json!("1.5"),
        json!("9223372036854775808"),
        json!([]),
        json!({}),
    ] {
        let config = json!({"compact_at": value});
        let empty = prepare("claude", config.clone(), &[]);
        assert!(!empty.env.contains_key(WINDOW), "{value}");
        let inherited = prepare("claude", config, &[(WINDOW, "12345")]);
        assert_eq!(inherited.env[WINDOW], "12345", "{value}");
    }
}
