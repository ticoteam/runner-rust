//! Failed Codex calls on synthetic frames and through the compiled-in child.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::providers::{Adapter, Effect};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

fn events(host: &mut Adapter, frame: Value) -> Vec<Value> {
    host.receive(frame)
        .into_iter()
        .map(|effect| {
            let Effect::Event(event) = effect else {
                panic!("unexpected provider operation");
            };
            if event["kind"] == "tool" {
                assert!(event.get("command").is_none() && event.get("output_tail").is_none());
            }
            event
        })
        .collect()
}

fn turn(host: &mut Adapter, method: &str, id: &str) {
    events(
        host,
        json!({"method":method,"params":{"threadId":"main",
            "turn":{"id":id,"status":"completed"}}}),
    );
}

fn active(settings: Value) -> Adapter {
    let mut host = Adapter::new("codex", settings).unwrap();
    turn(&mut host, "turn/started", "first");
    host
}

fn item(host: &mut Adapter, step: &str, thread: &str, turn: &str, item: Value) -> Vec<Value> {
    events(
        host,
        json!({"method":format!("item/{step}"),
            "params":{"threadId":thread,"turnId":turn,"item":item}}),
    )
}

fn failure(host: &mut Adapter, call: Value) -> Value {
    let mut rows = item(host, "completed", "main", "first", call);
    assert_eq!(rows.len(), 2);
    assert!(rows[0]["kind"] == "tool" && rows[1]["kind"] == "diagnostic");
    assert_eq!(rows[0]["item_id"], rows[1]["failed_tool"]["item_id"]);
    assert_eq!(rows[0]["tool"], rows[1]["failed_tool"]["tool"]);
    rows[1]["failed_tool"].take()
}

#[test]
fn pinned_codex_failure_details_follow_the_two_failed_calls() -> Result<()> {
    let Some(root) = std::env::var_os("TICO_FIXTURES") else {
        ensure!(std::env::var_os("CI").is_none(), "missing pinned fixtures");
        return Ok(());
    };
    let path = std::path::PathBuf::from(root).join("codex/failed-tools/stream.jsonl");
    let mut host = Adapter::new("codex", json!({}))?;
    let mut rows = Vec::new();
    for line in fs::read_to_string(path)?.lines() {
        rows.extend(events(&mut host, serde_json::from_str(line)?));
    }
    assert_eq!(rows.iter().filter(|r| r["kind"] == "tool").count(), 6);
    let failed: Vec<_> = rows
        .windows(2)
        .filter(|pair| pair[1]["failed_tool"].is_object())
        .map(|pair| {
            assert!(pair[0]["kind"] == "tool" && pair[0]["status"] == "failed");
            assert!(pair[0]["item_id"] == pair[1]["failed_tool"]["item_id"]);
            &pair[1]["failed_tool"]
        })
        .collect();
    assert_eq!(failed.len(), 2);
    let shell = failed[0];
    assert!(shell["item_id"] == "call_ui" && shell["tool"] == "shell");
    assert_eq!(shell["exit_code"], 1);
    let command = shell["command"].as_str().unwrap();
    assert!(command.contains("npx playwright test ui/tests/login.spec.ts"));
    let tail = shell["output_tail"].as_str().unwrap();
    assert!(tail.contains("Executable doesn't exist"));
    assert!(tail.ends_with("1 failed, 50 passed (31.2s)"));
    assert!(tail.lines().count() <= 40 && tail.len() <= 4096);
    assert!(!tail.contains("renders row 1\n"));
    let node = failed[1];
    assert!(node["item_id"] == "call_node" && node["tool"] == "node");
    assert!(node["exit_code"].is_null());
    let command = node["command"].as_str().unwrap();
    assert!(command.contains("chromium.launch()"));
    assert_eq!(
        node["output_tail"],
        "Error: Chromium is not installed (ENOENT)"
    );
    // Do not print the row or the fixture's token when this check fails.
    assert!(!json!(rows).to_string().contains("tico_live_"));
    Ok(())
}

#[test]
fn only_a_finished_failure_adds_one_diagnostic() {
    let mut host = active(json!({}));
    let call = |id: &str, status: &str, exit: Value| {
        json!({"type":"commandExecution","id":id,"command":"cargo test",
            "status":status,"exitCode":exit,"aggregatedOutput":"visible only on failure"})
    };
    for (id, status, exit) in [
        ("good", "completed", json!(0)),
        ("unknown", "completed", Value::Null),
        ("refused", "declined", Value::Null),
    ] {
        for step in ["started", "completed"] {
            let frame = call(id, status, exit.clone());
            let rows = item(&mut host, step, "main", "first", frame);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["kind"], "tool");
            assert!(!rows[0].to_string().contains("visible only"));
        }
    }
    // The exit status is enough, even if the server calls the item complete.
    for (id, status, exit) in [
        ("signalled", "completed", json!(-9)),
        ("unstarted", "failed", Value::Null),
    ] {
        let frame = call(id, status, exit.clone());
        let detail = failure(&mut host, frame.clone());
        assert_eq!(detail["exit_code"], exit);
        assert_eq!(detail["command"], "cargo test");
        assert_eq!(detail["output_tail"], "visible only on failure");
        assert!(item(&mut host, "completed", "main", "first", frame).is_empty());
    }
}

#[test]
fn credentials_are_masked_before_character_line_and_byte_bounds() {
    let mut host = active(json!({"env":{"DEMO_TOKEN":"paper/kite"}}));
    let mut run = |id: &str, command: String, output: String| {
        let detail = failure(
            &mut host,
            json!({"type":"commandExecution","id":id,"command":command,
                "status":"failed","exitCode":17,"aggregatedOutput":output}),
        );
        let text = |key: &str| detail[key].as_str().unwrap().to_owned();
        (text("command"), text("output_tail"))
    };
    let (command, tail) = run(
        "lines",
        format!("{}paper/kite trailing", "λ".repeat(994)),
        format!("{}paper%2Fkite\nlast\n\n", "old\n".repeat(80)),
    );
    assert_eq!(command.chars().count(), 1000);
    assert!(command.ends_with("[redac"));
    assert_eq!(tail.lines().count(), 40);
    assert!(tail.starts_with("old\n") && tail.ends_with("[redacted]\nlast"));
    let (_, tail) = run("wide", "ls".into(), "界".repeat(1600));
    assert_eq!(tail.len(), 4095);
    let output = format!("{}\nlast", "界".repeat(1600));
    let (_, tail) = run("split", "ls".into(), output);
    assert_eq!(tail, "last");
    // The byte cut lands inside this value unless it was masked beforehand.
    let output = format!("paper/kite{}", " x".repeat(2045));
    let (_, tail) = run("cut", "ls".into(), output);
    assert!(!tail.contains("kite"));
}

#[test]
fn each_kind_of_call_keeps_its_input_and_its_own_error_text() {
    let mut host = active(json!({}));
    let cases = [
        (
            json!({"type":"mcpToolCall","server":"demo","tool":"lookup",
                "arguments":{"query":"status","api_key":"paper \" kite"},
                "error":{"message":"Lookup refused: Bearer paper-label"}}),
            "mcp__demo__lookup",
            json!({"query":"status","api_key":"[redacted]"}).to_string(),
            "Lookup refused: [redacted]",
        ),
        (
            json!({"type":"mcpToolCall","server":"demo","tool":"read","arguments":{},
                "result":{"content":[{"type":"text","text":"No such row"}]}}),
            "mcp__demo__read",
            "{}".into(),
            "No such row",
        ),
        (
            json!({"type":"dynamicToolCall","tool":"node","arguments":"{\"code\":\"open()\"}",
                "contentItems":[{"type":"inputText","text":"One"},
                    {"type":"inputImage","imageUrl":"data:opaque-input"},
                    {"type":"inputText","text":"Two"}]}),
            "node",
            json!({"code":"open()"}).to_string(),
            "One\nTwo",
        ),
        (
            json!({"type":"fileChange","changes":[
                {"path":"notes/a.md","diff":"opaque-input"},{"path":"notes/b.md"}]}),
            "apply_patch",
            "notes/a.md notes/b.md".into(),
            "",
        ),
        (
            json!({"type":"functionCallOutput","namespace":"demo","name":"run",
                "output":"Not available"}),
            "demo__run",
            String::new(),
            "Not available",
        ),
        (
            json!({"type":"imageView","path":"images/a.png","error":"Unreadable"}),
            "view_image",
            "images/a.png".into(),
            "Unreadable",
        ),
        (
            json!({"type":"commandExecution","command":" make ","aggregatedOutput":" \n",
                "error":{"message":"Could not start"}}),
            "shell",
            "make".into(),
            "Could not start",
        ),
    ];
    for (index, (mut call, tool, command, output)) in cases.into_iter().enumerate() {
        call["id"] = json!(index.to_string());
        call["status"] = json!("failed");
        let detail = failure(&mut host, call);
        assert_eq!(detail["tool"], tool);
        assert_eq!(detail["command"], command);
        assert_eq!(detail["output_tail"], output);
        assert!(!detail.to_string().contains("opaque-input"));
    }
}

fn end(host: &mut Adapter, thread: &str, turn: &str, id: &str) -> Vec<Value> {
    let call = json!({"type":"commandExecution","id":id,"command":"make test",
        "status":"failed","exitCode":2,"aggregatedOutput":"boom"});
    item(host, "completed", thread, turn, call)
}

#[test]
fn a_late_failure_is_not_charged_to_the_next_turn() {
    let mut host = active(json!({}));
    let call = json!({"type":"commandExecution","id":"old","command":"make test"});
    item(&mut host, "started", "main", "first", call);
    turn(&mut host, "turn/completed", "first");
    turn(&mut host, "turn/started", "second");
    let late = end(&mut host, "main", "first", "old");
    assert!(late.iter().all(|row| row["failed_tool"].is_null()));
    let rows = end(&mut host, "main", "second", "new");
    assert_eq!(rows[1]["failed_tool"]["item_id"], "new");
}

#[test]
fn a_waiting_turn_does_not_take_over_an_earlier_subagent() {
    let mut host = active(json!({}));
    for (child, parent) in [("child", "main"), ("grandchild", "child")] {
        events(
            &mut host,
            json!({"method":"thread/started",
                "params":{"thread":{"id":child,"parentThreadId":parent}}}),
        );
    }
    // During its own turn, a subagent failure belongs to the attempt.
    let rows = end(&mut host, "child", "work", "now");
    assert_eq!(rows[0]["parent_id"], "child");
    assert_eq!(rows[1]["failed_tool"]["item_id"], "now");
    turn(&mut host, "turn/completed", "first");
    turn(&mut host, "turn/started", "second");
    let wait = json!({"type":"collabAgentToolCall","id":"wait","tool":"wait",
        "status":"inProgress","receiverThreadIds":["child","grandchild","main","fresh"]});
    item(&mut host, "started", "main", "second", wait);
    for child in ["child", "grandchild"] {
        let rows = end(&mut host, child, "work", child);
        assert_eq!(rows.len(), 1);
        assert!(rows[0]["kind"] == "tool" && rows[0]["status"] == "failed");
        assert_eq!(rows[0]["turn_id"], "first");
        assert_eq!(rows[0]["parent_id"], child);
    }
    let rows = end(&mut host, "fresh", "work", "fresh");
    assert_eq!(rows[0]["turn_id"], "second");
    assert_eq!(rows[1]["failed_tool"]["item_id"], "fresh");
    // Naming the main thread as a receiver must not make it a subagent.
    let rows = end(&mut host, "main", "second", "own");
    assert!(rows[0]["parent_id"].is_null() && rows.len() == 2);
}

#[derive(Default)]
struct Trace {
    claimed: bool,
    events: Vec<Value>,
    diagnostics: Vec<Value>,
    completion: Value,
}

async fn hub(
    State(shared): State<Arc<Mutex<Trace>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut trace = shared.lock().unwrap();
    Json(match route.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" if !trace.claimed => {
            trace.claimed = true;
            json!({"attempt":{"id":"sample","bot":"demo","lane":"work","lease_seconds":60,
                "config":{"runtime":"codex","model":"synthetic",
                    "synthetic_case":"codex-failed-tool"},
                "conversation":{"id":"demo"},
                "message":{"id":"ask","body":"start","from_actor":"human:fixture"}}})
        }
        "jobs/claim" => json!({"attempt":null}),
        "attempts/sample/start-place" => json!({"reserved":true}),
        "attempts/sample/started" => json!({"started":true}),
        "attempts/sample/inputs" => json!({"messages":[]}),
        "attempts/sample/renew" => json!({"lease_seconds":60}),
        "attempts/sample/events" => {
            trace
                .events
                .extend_from_slice(body["events"].as_array().unwrap());
            json!({"ack_seq":trace.events.len()})
        }
        "attempts/sample/diagnostics" => {
            trace.diagnostics.push(body);
            json!({})
        }
        "attempts/sample/complete" => {
            trace.completion = body;
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

/// Needs the `codex-failed-tool` case described in docs/codex_diagnostics.md.
#[tokio::test]
async fn managed_codex_uploads_the_failure_but_not_the_successful_call() -> Result<()> {
    let root = tempfile::tempdir()?;
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let config = root.path().join("runner.json");
    let url = format!("http://{}", socket.local_addr()?);
    fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let trace = Arc::new(Mutex::new(Trace::default()));
    let app = Router::new()
        .route("/api/v2/{*path}", post(hub))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_diagnostics":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(trace.clone());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(15),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .arg("--config")
            .arg(&config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    ensure!(result??.status.success(), "managed fixture did not finish");
    let trace = trace.lock().unwrap();
    assert_eq!(trace.completion["outcome"], "completed");
    assert_eq!(trace.completion["last_seq"], trace.events.len());
    for (index, event) in trace.events.iter().enumerate() {
        assert_eq!(event["seq"], index + 1);
    }
    let statuses: Vec<_> = trace
        .events
        .iter()
        .filter(|event| event["kind"] == "tool")
        .map(|event| event["payload"]["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["started", "completed", "started", "failed"]);
    let public = json!(trace.events).to_string();
    for text in ["failed_tool", "All quiet", "One case", "paper-label"] {
        assert!(!public.contains(text));
    }
    assert_eq!(trace.diagnostics.len(), 1);
    let details = trace.diagnostics[0]["failed_tools"].as_array().unwrap();
    assert_eq!(
        details,
        &[json!({"item_id":"bad","tool":"shell",
            "command":"DEMO_[redacted] cargo test",
            "exit_code":2,"output_tail":"[redacted]\nOne case failed"})]
    );
    let db = Connection::open_with_flags(
        root.path().join("runner-state/runner.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let left: i64 = db.query_row("SELECT count(*) FROM fixture_tool_failures", [], |row| {
        row.get(0)
    })?;
    assert_eq!(usize::try_from(left)?, 0);
    Ok(())
}
