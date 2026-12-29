//! Synthetic ACP prompts use Tokio's paused clock at the production intervals.
use anyhow::Result;
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, advance, timeout};

fn prompt() -> Adapter {
    let mut a = Adapter::new("agy", json!({"synthetic_case":"acp-children"})).unwrap();
    a.begin("fixture");
    a.receive(json!({"id":1,"result":{"agentInfo":{"version":"1.5.0"}}}));
    a.receive(json!({"id":2,"result":{}}));
    assert!(a.acp_silence_deadline().is_none());
    a.receive(json!({"id":3,"result":{"sessionId":"root"}}));
    due(&a, 900);
    a
}

fn due(a: &Adapter, seconds: u64) {
    assert_eq!(
        a.acp_silence_deadline(),
        Some(Instant::now() + Duration::from_secs(seconds))
    );
}

fn update(a: &mut Adapter, data: Value) -> Vec<Effect> {
    a.receive(json!({"method":"session/update","params":{"sessionId":"root","update":data}}))
}

fn end(a: &mut Adapter) -> Vec<Effect> {
    a.receive(json!({"id":4,"result":{"stopReason":"end_turn","usage":{"outputTokens":3}}}))
}

fn event<'a>(batch: &'a [Effect], kind: &str) -> &'a Value {
    batch
        .iter()
        .find_map(|effect| match effect {
            Effect::Event(row) if row["kind"] == kind => Some(row),
            _ => None,
        })
        .unwrap()
}

async fn wait(seconds: u64) {
    advance(Duration::from_secs(seconds)).await;
}

#[tokio::test(start_paused = true)]
async fn only_progress_and_requests_refresh_the_prompt() {
    let mut a = prompt();
    for kind in [
        "agent_message",
        "agent_message_chunk",
        "agent_thought",
        "agent_thought_chunk",
        "tool_call_content_chunk",
        "terminal_output_chunk",
        "terminal_update",
        "plan",
        "plan_update",
        "plan_removed",
        "compaction_update",
        "compaction_summary_chunk",
    ] {
        wait(899).await;
        update(
            &mut a,
            json!({"sessionUpdate":kind,"content":{"text":"partial"}}),
        );
        due(&a, 900);
    }
    wait(899).await;
    a.receive(
        json!({"id":"request","method":"session/request_permission","params":{"sessionId":"root"}}),
    );
    due(&a, 900);
    wait(899).await;
    a.line("diagnostic");
    a.receive(
        json!({"method":"session/update","params":{"sessionId":"elsewhere",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"text":"ignore"}}}}),
    );
    update(&mut a, json!({"sessionUpdate":"usage_update"}));
    update(&mut a, json!({"sessionUpdate":"config_option_update"}));
    a.steer("more");
    assert!(end(&mut a).is_empty());
    due(&a, 1);
    assert!(a.acp_silence().is_empty());
    wait(1).await;
    let failed = a.acp_silence();
    assert!(
        event(&failed, "turn_failed")["error"]
            .as_str()
            .unwrap()
            .starts_with("Antigravity sent nothing for 15 minutes")
    );
    assert_eq!(event(&failed, "status")["state"], "idle");
    assert!(failed.ends_with(&[Effect::Close, Effect::Terminate]));
    assert!(a.acp_silence().is_empty());
    assert!(a.acp_silence_deadline().is_none());
    assert!(a.receive(json!({"id":5,"result":{}})).is_empty());
    assert!(
        a.begin("again")
            .iter()
            .any(|e| matches!(e, Effect::Write(f) if f["method"] == "initialize"))
    );
}

#[tokio::test(start_paused = true)]
async fn quota_and_cancellation_take_precedence() {
    let mut a = prompt();
    update(
        &mut a,
        json!({"sessionUpdate":"agent_message_chunk",
        "content":{"text":"⚠ Weekly quota reached. Resets in 1h"}}),
    );
    wait(900).await;
    let batch = a.acp_silence();
    let failed = event(&batch, "turn_failed");
    assert_eq!(failed["limit"], true);
    assert!(failed["resets_at"].is_string());
    let mut a = prompt();
    a.interrupt();
    wait(901).await;
    assert!(a.acp_silence().is_empty());
    assert_eq!(
        event(&end(&mut a), "turn_completed")["status"],
        "interrupted"
    );
}

#[tokio::test(start_paused = true)]
async fn all_open_calls_must_end_before_the_clock_restarts() {
    let mut a = prompt();
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"unknown"}),
    );
    due(&a, 900);
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"execute"}),
    );
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"b","status":"pending"}),
    );
    wait(901).await;
    assert!(a.acp_silence_deadline().is_none());
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"b","status":"failed"}),
    );
    wait(901).await;
    assert!(a.acp_silence().is_empty());
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed"}),
    );
    due(&a, 900);
    assert_eq!(event(&end(&mut a), "turn_completed")["status"], "completed");
}

#[tokio::test(start_paused = true)]
async fn child_launch_survives_completion_but_failure_rearms_the_clock() {
    for status in ["completed", "failed"] {
        let mut a = prompt();
        update(
            &mut a,
            json!({"sessionUpdate":"tool_call","toolCallId":"task",
            "status":"in_progress","kind":"other","title":"Run invoke_subagent"}),
        );
        wait(930).await;
        update(
            &mut a,
            json!({"sessionUpdate":"tool_call_update","toolCallId":"task","status":status}),
        );
        wait(900).await;
        if status == "failed" {
            assert_eq!(event(&a.acp_silence(), "turn_failed")["limit"], false);
        } else {
            assert!(a.acp_silence_deadline().is_none());
            assert_eq!(event(&end(&mut a), "turn_completed")["status"], "completed");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn only_provider_launches_suspend_silence() {
    for (mut tool, child) in [
        (json!({"title":"Running start_subagent"}), true),
        (json!({"title":"Run invoke_subagent?"}), true),
        (
            json!({"title":"Run swarm","rawInput":{"action":" Add "}}),
            true,
        ),
        (
            json!({"_meta":{"antigravity":{"swarm":{"tool":"swarm","action":"add"}}}}),
            true,
        ),
        (
            json!({"title":"Run swarm","rawInput":{"action":"list"}}),
            false,
        ),
        (
            json!({"title":"Run post_message","rawInput":{"action":"add"}}),
            false,
        ),
        (
            json!({"title":"Run invoke_subagent","_meta":{"is_mcp_tool_call":true}}),
            false,
        ),
        (
            json!({"title":"Run invoke_subagent","kind":"execute"}),
            false,
        ),
    ] {
        let mut a = prompt();
        tool["sessionUpdate"] = json!("tool_call");
        tool["toolCallId"] = json!("launch");
        tool["status"] = json!("completed");
        update(&mut a, tool);
        assert_eq!(a.acp_silence_deadline().is_none(), child);
    }
}

fn command(a: &mut Adapter) {
    update(
        a,
        json!({"sessionUpdate":"tool_call","toolCallId":"cmd","kind":"execute"}),
    );
    assert!(end(a).is_empty());
}

#[tokio::test(start_paused = true)]
async fn only_this_turn_waits_for_the_command_or_schedule() {
    let mut a = prompt();
    command(&mut a);
    due(&a, 1800);
    wait(1800).await;
    assert_eq!(
        event(&a.acp_silence(), "turn_completed")["status"],
        "completed"
    );
    a.begin("next");
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call","toolCallId":"srv",
        "kind":"execute","rawInput":{"IsDaemon":true}}),
    );
    let done = a.receive(json!({"id":5,"result":{"stopReason":"end_turn"}}));
    assert_eq!(event(&done, "turn_completed")["status"], "completed");
    let mut a = prompt();
    update(
        &mut a,
        json!({"sessionUpdate":"tool_call","toolCallId":"alarm","title":"Run schedule"}),
    );
    assert!(end(&mut a).is_empty());
    wait(3600).await;
    assert!(a.acp_silence_deadline().is_none());
    assert!(a.steer("next").is_empty());
    let cancelled = a.interrupt();
    assert!(matches!(&cancelled[0], Effect::Write(frame) if frame["method"] == "session/cancel"));
    assert_eq!(event(&cancelled, "turn_completed")["status"], "interrupted");
}

#[tokio::test(start_paused = true)]
async fn hold_keeps_answer_usage_even_when_the_worker_exits() {
    let mut a = prompt();
    command(&mut a);
    let batch = a.exit(9, "");
    assert_eq!(event(&batch, "tokens")["output"], 3);
    assert_eq!(event(&batch, "turn_failed")["exit_code"], 9);
    assert!(a.acp_silence_deadline().is_none());
    let mut clean = prompt();
    command(&mut clean);
    let batch = clean.exit(0, "");
    assert_eq!(event(&batch, "turn_completed")["status"], "completed");
    assert_eq!(event(&batch, "tokens")["output"], 3);
    assert!(clean.acp_silence_deadline().is_none());
}

#[tokio::test(start_paused = true)]
async fn command_end_allows_a_reply_then_usage_or_quiet_settles_it() {
    for response in ["none", "quiet", "usage"] {
        let mut a = prompt();
        command(&mut a);
        update(
            &mut a,
            json!({"sessionUpdate":"tool_call_update","toolCallId":"cmd","status":"completed"}),
        );
        due(&a, 10);
        if response != "none" {
            update(
                &mut a,
                json!({"sessionUpdate":"agent_message_chunk","content":{"text":"ran"}}),
            );
            due(&a, 120);
        }
        let batch = if response == "usage" {
            update(&mut a, json!({"sessionUpdate":"usage_update"}))
        } else {
            wait(if response == "none" { 10 } else { 120 }).await;
            a.acp_silence()
        };
        assert_eq!(event(&batch, "tokens")["output"], 3);
        assert_eq!(event(&batch, "turn_completed")["status"], "completed");
        if response != "none" {
            assert_eq!(event(&batch, "message")["text"], "ran");
        }
    }
}

fn launch(a: &mut Adapter, swarm: bool) -> Value {
    let id = if swarm { "swarm:kid" } else { "task" };
    let title = if swarm {
        "Run swarm"
    } else {
        "Run invoke_subagent"
    };
    update(
        a,
        json!({"sessionUpdate":"tool_call","toolCallId":id,
        "status":"completed","title":title,"rawInput":{"action":"add"}}),
    );
    json!({"sessionUpdate":"fixture_children",
        "subagents":{"kid":{"conversationId":"kid","state":"SUBAGENT_STATE_ALIVE"}},
        "messages":{"root":[],"kid":[{"sender":"root","sourceMetadata":{
            "tool":{"toolCall":{"name":"invoke_subagent","id":"task"}}}}]}})
}

#[tokio::test(start_paused = true)]
async fn child_work_ends_on_a_direct_report_or_system_idle_notice() {
    for message in [
        json!({"sender":"kid"}),
        json!({"sender":"system","sourceMetadata":{"conversationId":"kid"}}),
    ] {
        let mut a = prompt();
        let mut records = launch(&mut a, false);
        update(&mut a, records.clone());
        assert!(end(&mut a).is_empty());
        wait(100).await;
        records["messages"]["root"] = json!([{"sender":"system","content":"kid gone idle"}]);
        update(&mut a, records.clone());
        assert!(a.acp_silence_deadline().is_none());
        records["messages"]["root"] = json!([message]);
        update(&mut a, records);
        update(
            &mut a,
            json!({"sessionUpdate":"agent_message_chunk","content":{"text":"done"}}),
        );
        let done = update(&mut a, json!({"sessionUpdate":"usage_update"}));
        assert_eq!(event(&done, "message")["text"], "done");
        assert_eq!(event(&done, "turn_completed")["status"], "completed");
    }
}

#[tokio::test(start_paused = true)]
async fn unproven_or_dead_children_do_not_hold_an_answer() {
    for invalid in [
        "sender", "call", "killed", "id", "inbox", "root", "overflow",
    ] {
        let mut a = prompt();
        let mut records = launch(&mut a, false);
        match invalid {
            "sender" => records["messages"]["kid"][0]["sender"] = json!("other"),
            "call" => {
                records["messages"]["kid"][0]["sourceMetadata"]["tool"]["toolCall"]["id"] =
                    json!("other")
            }
            "killed" => records["subagents"]["kid"]["state"] = json!("SUBAGENT_STATE_KILLED"),
            "id" => records["subagents"]["kid"]["conversationId"] = json!("other"),
            "inbox" => records["messages"]["kid"] = Value::Null,
            "root" => records["messages"]["root"] = Value::Null,
            _ => records["messages"]["root"] = Value::Array(vec![json!({}); 257]),
        }
        update(&mut a, records);
        assert_eq!(event(&end(&mut a), "turn_completed")["status"], "completed");
    }
}

#[tokio::test(start_paused = true)]
async fn roster_decides_even_with_board_traffic_or_an_unreadable_inbox() {
    for mut state in [
        json!({"killed":true}),
        json!({"desired_state":"STOPPED"}),
        json!({"phase":"KILLED"}),
        json!({"wake_mode":"mentions"}),
        json!({"wake_mode":"anything"}),
    ] {
        let mut a = prompt();
        let mut records = launch(&mut a, true);
        records["members"] = json!({"member":{"conversation_id":"kid","wake_mode":"working"}});
        records["messages"]["root"] = json!([{"sender":"kid","content":"board update"}]);
        update(&mut a, records.clone());
        assert!(end(&mut a).is_empty());
        for inbox in [Value::Null, Value::Array(vec![json!({}); 257])] {
            records["messages"]["root"] = inbox;
            update(&mut a, records.clone());
            assert!(a.acp_silence_deadline().is_none());
        }
        state["conversation_id"] = json!("kid");
        records["members"]["member"] = state;
        update(&mut a, records);
        due(&a, 10);
        wait(10).await;
        assert_eq!(
            event(&a.acp_silence(), "turn_completed")["status"],
            "completed"
        );
    }
}

#[tokio::test]
async fn managed_silent_worker_fails_once_after_streaming() -> Result<()> {
    use axum::{
        Json, Router,
        extract::Path,
        routing::{get, post},
    };
    use std::sync::{Arc, Mutex};
    use tokio::process::Command;

    #[derive(Default)]
    struct Hub {
        claimed: bool,
        events: Vec<Value>,
        finished: Vec<Value>,
    }
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let shared = Arc::new(Mutex::new(Hub::default()));
    let service = shared.clone();
    let route = move |Path(route): Path<String>, Json(body): Json<Value>| async move {
        let mut hub = service.lock().unwrap();
        Json(match route.split('/').collect::<Vec<_>>().as_slice() {
            ["runners", "heartbeat"] => json!({"turns_at_once":1}),
            ["jobs", "claim"] if !hub.claimed => {
                hub.claimed = true;
                json!({"attempt":{"id":"silent","lane":"main","bot":"test","lease_seconds":60,
                    "config":{"runtime":"antigravity","model":"demo","synthetic_case":"acp-silent"},
                    "message":{"id":"hello","from_actor":"human:test","body":"fixture"},
                    "conversation":{"id":"room"}}})
            }
            ["jobs", "claim"] => json!({"attempt":null}),
            ["attempts", _, "start-place"] => json!({"reserved":true}),
            ["attempts", _, "started"] => json!({"started":true}),
            ["attempts", _, "inputs"] => json!({"messages":[]}),
            ["attempts", _, "renew"] => json!({"lease_seconds":60}),
            ["attempts", _, "events"] => {
                hub.events
                    .extend_from_slice(body["events"].as_array().unwrap());
                json!({"ack_seq":hub.events.last().unwrap()["seq"]})
            }
            ["attempts", _, "complete"] => {
                hub.finished.push(body);
                json!({"accepted":true})
            }
            _ => json!({}),
        })
    };
    let app = Router::new()
        .route("/api/v2/{*path}", post(route))
        .route("/api/v2/runners/desired", get(|| async { Json(json!({})) }))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(25),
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
    .await??;
    server.abort();
    assert!(output.status.success());
    let hub = shared.lock().unwrap();
    assert_eq!(hub.finished.len(), 1);
    assert_eq!(hub.finished[0]["outcome"], "failed");
    assert!(hub.events.iter().any(|event| event["kind"] == "delta"));
    Ok(())
}
