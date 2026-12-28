//! Exercise the real executable against disposable fixtures and a loopback hub.
use anyhow::Result;
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

fn runner() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
    cmd.env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    cmd
}

fn fixture(url: &str, integrations: Value) -> Result<TempDir> {
    let dir = tempfile::tempdir()?;
    let config = json!({"synthetic":true, "url":url, "integrations":integrations});
    fs::write(dir.path().join("runner.json"), config.to_string())?;
    Ok(dir)
}

fn configured(dir: &Path) -> Command {
    let mut cmd = runner();
    cmd.current_dir(dir)
        .arg("--config")
        .arg(dir.join("runner.json"));
    cmd
}

async fn run(cmd: &mut Command, code: i32) -> Result<Output> {
    let output = timeout(Duration::from_secs(15), cmd.output()).await??;
    assert_eq!(output.status.code(), Some(code));
    Ok(output)
}

async fn report(dir: &Path, args: &[&str], code: i32) -> Result<Value> {
    let out = run(configured(dir).args(args), code).await?;
    Ok(serde_json::from_slice(&out.stdout)?)
}

const OFFLINE: &str = "http://127.0.0.1:8765";

#[tokio::test]
async fn metadata_and_enrollment_refusal_require_no_registration() -> Result<()> {
    for (arg, expected) in [("--version", "tico-runner 0.5.4"), ("--release", "dev")] {
        assert_eq!(
            String::from_utf8(run(runner().arg(arg), 0).await?.stdout)?.trim(),
            expected
        );
    }
    let id = run(runner().arg("--build-id"), 0).await?;
    assert!(!id.stdout.is_empty());
    let dir = tempfile::tempdir()?;
    let refusal = run(
        configured(dir.path()).args([
            "enroll",
            "--url",
            OFFLINE,
            "--code-file",
            "absent",
            "--label",
            "fixture",
            "--projects",
            ".",
        ]),
        2,
    )
    .await?;
    assert!(String::from_utf8(refusal.stderr)?.contains("enrollment disabled"));
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    run(runner().arg("status"), 2).await?;
    Ok(())
}

#[tokio::test]
async fn profiles_are_virtual_and_only_the_default_can_login() -> Result<()> {
    let root = fixture(OFFLINE, json!({}))?;
    let dir = root.path();
    let empty = report(dir, &["profile", "list"], 0).await?;
    assert_eq!(empty["default_profile"], "");
    let added = report(dir, &["profile", "add", "local-1"], 0).await?;
    assert_eq!(added["profile"], "local-1");
    assert_eq!(added["dir"], "profiles/local-1");
    assert_eq!(added["default_profile"], added["profile"]);
    let next = report(dir, &["profile", "add", "second", "--share-operator"], 0).await?;
    assert_eq!(next["default_profile"], "local-1");
    for runtime in ["codex", "claude", "antigravity", "pi"] {
        let login = report(dir, &["profile", "login", "local-1", runtime], 0).await?;
        assert_eq!(login["signed_in"], true);
    }
    for args in [
        "profile login second pi",
        "profile login local-1 unknown",
        "profile add local-1",
        "profile add a--b",
        "profile add ../outside",
    ] {
        run(configured(dir).args(args.split_whitespace()), 2).await?;
    }
    let list = report(dir, &["profile", "list"], 0).await?;
    assert_eq!(
        list["profiles"]["local-1"]["runtimes"]
            .as_object()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(list["profiles"]["second"]["share_operator"], true);
    assert_eq!(fs::read_dir(dir)?.count(), 1);
    let shared = fixture(OFFLINE, json!({}))?;
    report(
        shared.path(),
        &["profile", "add", "shared", "--share-operator"],
        0,
    )
    .await?;
    run(
        configured(shared.path()).args(["profile", "login", "shared", "pi"]),
        2,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn doctor_and_status_inspect_without_preparing_a_checkout() -> Result<()> {
    let app = Router::new()
        .route("/api/v2/runners/assignments", get(|| async {
            Json(json!([
                {"bot":"old", "state":"archived", "runtime":"unknown"},
                {"bot":"active", "config":{"runtime":"unknown"}},
                {"bot":"active", "config":{"runtime":"codex"}},
                {"bot":"broken", "config":{"runtime":"codex","harness":"unsupported"}},
                {"bot":"offline", "config":{"runtime":"pi"}}
            ]))
        }))
        .route("/api/v2/runners/eligible", get(|| async { Json(json!([{"bot":"extra"}])) }))
        .route("/api/v2/runners/me/repositories", get(|| async {
            Json(json!({"repositories":[{"full_name":"team/repo"},{"full_name":"team/new"},{"full_name":"../bad"}]}))
        }));
    let (url, server) = serve(app).await?;
    let root = fixture(
        &url,
        json!({
            "runner_id":"test-runner", "accounts":{"signed_out":["pi"]},
            "repository_status":{"team/repo":{"state":"ready", "size_mb":4}}
        }),
    )?;
    let dir = root.path();
    let status = report(dir, &["status"], 0).await?;
    assert_eq!(status["runner_id"], "test-runner");
    assert_eq!(status["assignments"].as_array().unwrap().len(), 5);
    assert_eq!(status["eligible"][0]["bot"], "extra");
    report(dir, &["screen", "on"], 0).await?;
    let doctor = report(dir, &["doctor"], 1).await?;
    assert_eq!(doctor["runner_id"], status["runner_id"]);
    assert_eq!(doctor["checks"].as_array().unwrap().len(), 3);
    assert_eq!(doctor["checks"][0]["bot"], "active");
    assert_eq!(doctor["checks"][0]["ready"], true);
    let state = &doctor["readiness"];
    assert!(state["bots"].get("old").is_none());
    assert_eq!(state["engine"]["name"], "rust");
    assert_eq!(state["screen"]["available"], true);
    assert_eq!(state["bots"]["broken"]["ready"], false);
    assert_eq!(state["bots"]["offline"]["sign_in"], "missing");
    assert_eq!(doctor["repositories"].as_array().unwrap().len(), 2);
    assert_eq!(doctor["repositories"][0]["size_mb"], 4);
    assert_eq!(doctor["repositories"][1]["state"], "cloning");
    assert_eq!(fs::read_dir(dir)?.count(), 1);
    server.abort();
    Ok(())
}

async fn serve(app: Router) -> Result<(String, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((url, task))
}

#[tokio::test]
async fn adoption_requires_scope_merges_selectors_and_fences_each_assignment() -> Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new()
        .route(
            "/api/v2/runners/eligible",
            get(|| async {
                Json(json!([
                    {"bot":"here", "team":"eng", "runner_id":"synthetic-runner"},
                    {"bot":"build", "team":"eng", "generation":8},
                    {"bot":"other", "team":"sales", "generation":4},
                    {"bot":"ignore", "team":"ops", "generation":9}
                ]))
            }),
        )
        .route(
            "/api/v2/runners/adopt",
            post(move |Json(body): Json<Value>| async move {
                tx.send(body).unwrap();
                Json(json!({}))
            }),
        );
    let (url, server) = serve(app).await?;
    let root = fixture(&url, json!({}))?;
    let dir = root.path();
    run(configured(dir).arg("adopt"), 2).await?;
    run(configured(dir).args(["adopt", "--team", ""]), 2).await?;
    run(configured(dir).args(["adopt", "--bot", "missing"]), 2).await?;
    let local = report(dir, &["adopt", "--bot", "here", "--json"], 0).await?;
    assert_eq!(local["assigned"], json!([]));
    let out = run(
        configured(dir).args(["adopt", "--team", "eng", "--bot", "other", "--bot", "build"]),
        0,
    )
    .await?;
    assert_eq!(
        String::from_utf8(out.stdout)?,
        "Assigned build to this machine\nAssigned other to this machine\n"
    );
    assert_eq!(
        rx.try_recv()?,
        json!({"bot":"build","expected_generation":8})
    );
    assert_eq!(
        rx.try_recv()?,
        json!({"bot":"other","expected_generation":4})
    );
    assert!(rx.try_recv().is_err());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn hub_refusals_are_failures_without_echoing_hub_details() -> Result<()> {
    let app = Router::new().fallback(|| async {
        (
            StatusCode::CONFLICT,
            Json(json!({"error":{"detail":"fixture-detail"}})),
        )
    });
    let (url, server) = serve(app).await?;
    let root = fixture(&url, json!({}))?;
    for args in ["adopt --team eng", "doctor", "status"] {
        let out = run(configured(root.path()).args(args.split_whitespace()), 1).await?;
        assert!(!String::from_utf8(out.stderr)?.contains("fixture-detail"));
        assert!(out.stdout.is_empty());
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn flight_combines_rotations_timing_marks_and_bounded_windows() -> Result<()> {
    let root = fixture(OFFLINE, json!({}))?;
    let dir = root.path();
    let empty = run(configured(dir).args(["flight", "summary"]), 0).await?;
    assert!(String::from_utf8(empty.stdout)?.contains("No flight file"));
    assert!(!dir.join("runner-state").exists());
    let now = chrono::Utc::now();
    let ts = now.timestamp();
    let turn = json!({
        "kind":"runner.turn","ts":now.to_rfc3339(),"bot":"runner-bot","runtime":"codex",
        "outcome":"completed","total_ms":5000,"phases":{
            "claimed":0,"prepared":400,"start_asked":40,"fetch_skipped":410,
            "refreshed":900,"acknowledged":900,"finished":5000
        }
    });
    fs::write(
        dir.join("flight.ndjson.4"),
        format!(
            "{}\n{}\n{}\n",
            json!({"kind":"runner.turn","ts":ts-600,"bot":"expired"}),
            json!({"kind":"runner.start","ts":ts}),
            turn
        ),
    )?;
    fs::write(dir.join("flight.ndjson.5"), turn.to_string())?;
    let rows = [
        json!({"kind":"runner.heartbeat","ok":true,"tries":1,"ms":1500,"ts":ts}),
        json!({"kind":"runner.heartbeat","ok":false,"status":503,"ms":2,"tries":2,"ts":ts}),
        json!({"kind":"runner.git","verb":"fetch","repo":"demo","ms":7000,"ts":ts,"argv":"omitted"}),
        json!({"kind":"runner.process","rss_bytes":2097152,"turns":0,"dropped":3,"ts":ts}),
        json!({"kind":"unrelated","ts":ts,"ignored":true}),
    ];
    let mut lines = rows.iter().map(Value::to_string).collect::<Vec<_>>();
    lines.push("incomplete".into());
    fs::write(dir.join("flight.ndjson"), lines.join("\n"))?;
    let command = || {
        let mut cmd = runner();
        cmd.args(["flight", "summary", "--dir"]).arg(dir);
        cmd
    };
    let text = String::from_utf8(run(command().args(["--since", "1.5m"]), 0).await?.stdout)?;
    for expected in [
        "Runner starts: 1",
        "Turns: 1",
        "runner-bot codex completed 5.0s",
        "refreshed+0.9s acknowledged+0.9s",
        "acknowledged -> finished: 4.1s max",
        "0.5s on the runner's recent fetch",
        "1 of 1 turns asked at least once",
        "2 (1 failed",
        "1.5s tries 1",
        "git fetch demo 7.0s",
        "2 MB peak",
        "Dropped records: 3",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
    assert!(!text.contains("expired"));
    let out = run(command().args(["--since", "90", "--json"]), 0).await?;
    let result: Value = serde_json::from_slice(&out.stdout)?;
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 6);
    assert_eq!(records[0]["verb"], "fetch");
    assert!(records[0].get("argv").is_none());
    for value in ["1w", "1e3", "NaN", "h", "1..2d"] {
        run(command().args(["--since", value]), 2).await?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("flight.ndjson", dir.join("flight.ndjson.1"))?;
        run(&mut command(), 2).await?;
    }
    Ok(())
}

fn git_config() -> Value {
    json!({"git_helper":{
        "synthetic":true, "repositories":["team/demo","team/second"],
        "default_repo":"team/demo", "bot":"worker"
    }})
}

async fn helper(dir: &Path, flags: &[&str], request: &str) -> Result<Output> {
    let mut child = configured(dir)
        .arg("git-credential")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .await?;
    Ok(timeout(Duration::from_secs(10), child.wait_with_output()).await??)
}

#[tokio::test]
async fn git_helper_only_answers_synthetic_get_and_never_persists() -> Result<()> {
    let root = fixture(OFFLINE, git_config())?;
    let dir = root.path();
    let before = fs::read(dir.join("runner.json"))?;
    let request = "protocol=https\nhost=github.test\npath=Team/Demo.git\n\n";
    let out = helper(
        dir,
        &["--bot", "worker", "--socket", "synthetic", "get"],
        request,
    )
    .await?;
    assert!(out.status.success());
    assert_eq!(
        out.stdout,
        b"username=x-access-token\npassword=synthetic-placeholder\n"
    );
    assert_eq!(
        helper(dir, &[], "host=github.test\n\n").await?.stdout,
        out.stdout
    );
    for ignored in [
        "host=outside.invalid\n",
        "protocol=http\nhost=github.test\n",
    ] {
        let response = helper(dir, &["get"], ignored).await?;
        assert!(response.status.success());
        assert!(response.stdout.is_empty());
    }
    for wrong in [["--bot", "other"], ["--socket", "unexpected"]] {
        assert_eq!(helper(dir, &wrong, request).await?.stdout, b"quit=true\n");
    }
    let missing = helper(dir, &["get"], "host=github.test\npath=team/other\n").await?;
    assert_eq!(missing.stdout, b"quit=true\n");
    let duplicate = helper(dir, &["get"], "host=github.test\nhost=github.test\n").await?;
    assert_eq!(duplicate.status.code(), Some(2));
    for verb in ["store", "erase"] {
        let output = run(configured(dir).args(["git-credential", verb]), 0).await?;
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
    assert_eq!(fs::read(dir.join("runner.json"))?, before);
    assert_eq!(fs::read_dir(dir)?.count(), 1);
    let unmarked = fixture(OFFLINE, json!({}))?;
    run(
        configured(unmarked.path()).args(["git-credential", "get"]),
        2,
    )
    .await?;
    let unconfigured = run(runner().args(["git-credential", "get"]), 0).await?;
    assert!(unconfigured.stdout.is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn gh_name_selects_a_fixture_repository_without_executing_gh() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let root = fixture(OFFLINE, git_config())?;
    let gh = || {
        let mut cmd = configured(root.path());
        cmd.as_std_mut().arg0("gh");
        cmd
    };
    for (args, expected) in [
        ("pr list", "team/demo"),
        (
            "pr view --title https://github.test/team/other -R team/second",
            "team/second",
        ),
        ("pr list -Rteam/second", "team/second"),
        ("repo clone git@github.com:team/second.git", "team/second"),
        ("api /repos/team/second/issues", "team/second"),
        (
            "pr view https://github.test/team/second/pull/2",
            "team/second",
        ),
        ("issue view --repo=Team/Second", "team/second"),
    ] {
        let output = run(gh().args(args.split_whitespace()), 0).await?;
        let row: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(row, json!({"repository":expected,"synthetic":true}));
    }
    for invalid in [
        "pr list --repo bad",
        "pr list --repo=team/other",
        "pr list -R",
    ] {
        let output = run(gh().args(invalid.split_whitespace()), 1).await?;
        assert!(output.stdout.is_empty());
    }
    Ok(())
}
