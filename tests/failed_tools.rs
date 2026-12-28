//! Claude failures on a synthetic stream and through the compiled-in child.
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

fn events(a: &mut Adapter, frame: Value) -> Vec<Value> {
    a.receive(frame)
        .into_iter()
        .map(|effect| {
            let Effect::Event(event) = effect else {
                panic!("unexpected provider operation");
            };
            let encoded = event.to_string();
            for marker in [
                "paper/kite",
                "paper%2Fkite",
                "private-sample",
                "opaque-input",
            ] {
                assert!(!encoded.contains(marker));
            }
            if event["kind"] == "tool" {
                assert!(event.get("command").is_none() && event.get("output_tail").is_none());
            }
            event
        })
        .collect()
}

fn start(a: &mut Adapter, id: &str, name: &str, input: Value) -> Vec<Value> {
    events(
        a,
        json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":id,"name":name,"input":input}]}}),
    )
}

fn fail(a: &mut Adapter, id: &str, content: Value) -> Vec<Value> {
    events(
        a,
        json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":id,"is_error":true,"content":content}]}}),
    )
}

#[test]
fn whole_values_are_masked_before_character_line_and_byte_bounds() {
    let mut a = Adapter::new("claude", json!({"env":{"DEMO_TOKEN":"paper/kite"}})).unwrap();
    a.begin("start");
    let command = format!("ls {}paper/kite trailing", "λ".repeat(294));
    let rows = start(&mut a, "c", "Bash", json!({"command":command}));
    assert_eq!(rows[0]["summary"], "ls");
    let content = format!("Exit code 17\n{}paper%2Fkite\nlast\n", "old\n".repeat(80));
    let rows = fail(&mut a, "c", json!(content));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[1]["kind"], "diagnostic");
    let detail = &rows[1]["failed_tool"];
    assert_eq!(detail["exit_code"], 17);
    let command = detail["command"].as_str().unwrap();
    assert_eq!(command.chars().count(), 300);
    assert!(!command.contains("pap"));
    let tail = detail["output_tail"].as_str().unwrap();
    assert_eq!(tail.lines().count(), 40);
    assert!(tail.ends_with("[redacted]\nlast"));
    assert!(fail(&mut a, "c", json!("duplicate")).is_empty());
    start(&mut a, "d", "Bash", json!({"command":"ls"}));
    let rows = fail(&mut a, "d", json!("界".repeat(1600)));
    let detail = &rows[1]["failed_tool"];
    assert_eq!(detail["output_tail"].as_str().unwrap().len(), 4095);
    assert!(detail["exit_code"].is_null());
    start(&mut a, "e", "Bash", json!({}));
    let rows = fail(&mut a, "e", json!(format!("{}\nlast", "界".repeat(1600))));
    assert_eq!(rows[1]["failed_tool"]["output_tail"], "last");
}

#[test]
fn streamed_edits_keep_only_the_path_and_opaque_calls_keep_no_arguments() {
    let mut a = Adapter::new("claude", json!({"env":{"DEMO_TOKEN":"paper/kite"}})).unwrap();
    a.begin("start");
    events(
        &mut a,
        json!({"type":"stream_event","event":{"type":"content_block_start",
            "content_block":{"type":"tool_use","id":"edit","name":"Edit"}}}),
    );
    let input = json!({"file_path":"notes.md","old_string":"opaque-input"});
    let rows = start(&mut a, "edit", "Edit", input);
    assert_eq!(rows[0]["summary"], "notes.md");
    let blocks = json!([{"text":"Read first."},{"image":"opaque-input"},{"text":"paper/kite"}]);
    let rows = fail(&mut a, "edit", blocks);
    let detail = &rows[1]["failed_tool"];
    assert_eq!(detail["command"], "notes.md");
    assert_eq!(detail["output_tail"], "Read first.\n[redacted]");
    assert!(detail["exit_code"].is_null());
    for name in ["Skill", "mcp__example__lookup"] {
        let input = json!({"command":"opaque-input","path":"opaque-input","args":"opaque-input"});
        let rows = start(&mut a, name, name, input);
        assert_eq!(rows[0]["summary"], "");
        let rows = fail(&mut a, name, json!("opaque-input"));
        assert_eq!(rows[1]["failed_tool"]["output_tail"], "");
        assert_eq!(rows[1]["failed_tool"]["command"], "");
    }
}

#[test]
fn only_the_terminal_notification_reports_a_background_failure() {
    let mut a = Adapter::new("claude", json!({})).unwrap();
    a.begin("start");
    start(&mut a, "worker", "Agent", json!({"prompt":"opaque-input"}));
    events(
        &mut a,
        json!({"type":"system","subtype":"task_started","task_id":"job",
            "tool_use_id":"worker","is_backgrounded":true}),
    );
    assert!(fail(&mut a, "worker", json!("early")).is_empty());
    let notice = json!({"type":"system","subtype":"task_notification","task_id":"job",
        "status":"failed","summary":"Exit code 7\nprivate-sample\nworker stopped"});
    let rows = events(&mut a, notice.clone());
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[1]["failed_tool"]["item_id"], "worker");
    assert!(rows[1]["failed_tool"]["exit_code"].is_null());
    let tail = rows[1]["failed_tool"]["output_tail"].as_str().unwrap();
    assert!(tail.ends_with("worker stopped"));
    assert!(events(&mut a, notice).is_empty());
}

#[test]
fn pinned_claude_failure_details_follow_the_two_failed_calls() -> Result<()> {
    let Some(root) = std::env::var_os("TICO_FIXTURES") else {
        ensure!(std::env::var_os("CI").is_none(), "missing pinned fixtures");
        return Ok(());
    };
    let path = std::path::PathBuf::from(root).join("claude/failed-tools/stream.jsonl");
    let mut a = Adapter::new("claude", json!({}))?;
    a.begin("start");
    let mut rows = Vec::new();
    for line in fs::read_to_string(path)?.lines() {
        rows.extend(events(&mut a, serde_json::from_str(line)?));
    }
    let tools: Vec<_> = rows.iter().filter(|r| r["kind"] == "tool").collect();
    assert_eq!(tools.len(), 6);
    let failures: Vec<_> = rows
        .windows(2)
        .filter(|w| w[1]["failed_tool"].is_object())
        .map(|w| {
            assert!(w[0]["kind"] == "tool" && w[0]["status"] == "failed");
            assert!(w[0]["item_id"] == w[1]["failed_tool"]["item_id"]);
            &w[1]["failed_tool"]
        })
        .collect();
    assert_eq!(failures.len(), 2);
    let bash = failures[0];
    assert!(bash["tool"] == "Bash" && bash["exit_code"] == 1);
    let command = bash["command"].as_str().unwrap();
    assert!(command.ends_with("npx playwright test ui/tests/login.spec.ts"));
    let tail = bash["output_tail"].as_str().unwrap();
    assert!(tail.contains("Executable doesn't exist") && tail.ends_with("1 failed, 50 passed"));
    assert!(tail.lines().count() <= 40 && !tail.contains("Exit code 1"));
    let edit = failures[1];
    assert!(edit["command"].as_str().unwrap().ends_with("notes.md"));
    assert!(
        edit["output_tail"]
            .as_str()
            .unwrap()
            .contains("File has not been read yet")
    );
    let alphabet: String = ('a'..='z').collect();
    assert!(!json!(rows).to_string().contains(&alphabet));
    Ok(())
}

#[derive(Default)]
struct Trace {
    claimed: bool,
    events: Vec<Value>,
    diagnostics: Vec<Value>,
    completion: Value,
    leaked: bool,
}

async fn post_request(
    State(shared): State<Arc<Mutex<Trace>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut trace = shared.lock().unwrap();
    let text = body.to_string();
    trace.leaked |= text.contains("private-sample")
        || (!route.ends_with("/diagnostics")
            && (text.contains("failed_tool") || text.contains("One case failed")));
    let reply = match route.as_str() {
        "runners/heartbeat" => json!({"turns_at_once":1}),
        "jobs/claim" if !trace.claimed => {
            trace.claimed = true;
            json!({"attempt":{"id":"sample","bot":"demo","lane":"work","lease_seconds":60,
                "config":{"runtime":"claude","model":"synthetic","capture_stream":"on",
                    "synthetic_case":"claude-failed-tool"},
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
    };
    Json(reply)
}

#[tokio::test]
async fn managed_failure_never_takes_a_sequence_and_only_uploads_when_enabled() -> Result<()> {
    for enabled in [false, true] {
        let root = tempfile::tempdir()?;
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", socket.local_addr()?);
        let config = root.path().join("runner.json");
        fs::write(
            &config,
            json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
        )?;
        let trace = Arc::new(Mutex::new(Trace::default()));
        let app = Router::new()
            .route("/api/v2/{*path}", post(post_request))
            .route(
                "/api/v2/runners/desired",
                get(move || async move { Json(json!({"features":{"run_diagnostics":enabled}})) }),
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
                .arg(config)
                .args(["run", "--once"])
                .output(),
        )
        .await;
        server.abort();
        let output = result??;
        ensure!(output.status.success());
        for bytes in [output.stdout, output.stderr] {
            assert!(!String::from_utf8_lossy(&bytes).contains("private-sample"));
        }
        let trace = trace.lock().unwrap();
        assert!(!trace.leaked);
        assert_eq!(trace.completion["outcome"], "completed");
        assert_eq!(trace.completion["last_seq"], trace.events.len());
        for (i, event) in trace.events.iter().enumerate() {
            assert_eq!(event["seq"], i + 1);
        }
        let tools: Vec<_> = trace
            .events
            .iter()
            .filter(|e| e["kind"] == "tool")
            .collect();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[1]["payload"]["status"], "failed");
        let db = Connection::open_with_flags(
            root.path().join("runner-state/runner.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut query = db.prepare("SELECT detail FROM fixture_tool_failures")?;
        let saved = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(trace.diagnostics.len(), usize::from(enabled));
        assert_eq!(saved.len(), usize::from(!enabled));
        let detail = if enabled {
            trace.diagnostics[0]["failed_tools"][0].clone()
        } else {
            serde_json::from_str(&saved[0])?
        };
        assert!(!detail.to_string().contains("private-sample"));
        assert_eq!(detail["item_id"], "check");
        assert_eq!(detail["exit_code"], 2);
        assert!(detail["command"].as_str().unwrap().ends_with("cargo test"));
        assert!(
            detail["output_tail"]
                .as_str()
                .unwrap()
                .ends_with("One case failed")
        );
    }
    Ok(())
}
