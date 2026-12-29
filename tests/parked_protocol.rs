//! Between turns only the keeper may read from or write to a managed fixture.
use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::lifecycle::SessionOutput;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    process::Command,
    time::{advance, timeout},
};

type Session = SessionOutput<BufReader<DuplexStream>, DuplexStream>;

fn parked(runtime: &str, capacity: usize) -> (Session, DuplexStream, BufReader<DuplexStream>) {
    let (stdout, reader) = duplex(4096);
    let (stdin, writer) = duplex(capacity);
    let mut session = SessionOutput::with_input(BufReader::new(reader), runtime, writer);
    session.park();
    assert!(session.input().is_none());
    (session, stdout, BufReader::new(stdin))
}

async fn send(out: &mut DuplexStream, frame: Value) -> Result<()> {
    out.write_all(format!("{frame}\n").as_bytes()).await?;
    Ok(())
}

#[tokio::test]
async fn parked_pi_cancels_a_dialog_without_starting_another_turn() -> Result<()> {
    let (mut session, mut out, mut input) = parked("pi", 4096);
    send(
        &mut out,
        json!({"type":"extension_ui_request","id":"a","method":"confirm"}),
    )
    .await?;
    assert_eq!(
        answer(&mut input).await?,
        json!({"type":"extension_ui_response","id":"a","cancelled":true})
    );
    session.resume();
    assert!(session.open());
    Ok(())
}

async fn answer(input: &mut BufReader<DuplexStream>) -> Result<Value> {
    let mut line = String::new();
    timeout(Duration::from_secs(2), input.read_line(&mut line)).await??;
    Ok(serde_json::from_str(&line)?)
}

#[tokio::test]
async fn acp_cancels_without_an_attempt_and_resumes_in_order() -> Result<()> {
    let (mut session, mut out, mut input) = parked("antigravity", 4096);
    out.write_all(b"missing json\n").await?;
    for frame in [
        json!({"id":99,"result":{}}),
        json!({"method":"session/request_permission"}),
        json!({"id":null,"method":"session/elicitation"}),
        json!({"id":"late","method":"session/request_permission","params":{
            "options":[{"kind":"allow_once","optionId":"allow"}]}}),
        json!({"id":0,"method":"session/elicitation"}),
        json!({"id":1,"method":"elicitation/create"}),
        json!({"id":"other","method":"fixture/unknown"}),
    ] {
        send(&mut out, frame).await?;
    }
    assert_eq!(
        answer(&mut input).await?,
        json!({"jsonrpc":"2.0","id":"late","result":{"outcome":{"outcome":"cancelled"}}})
    );
    for id in [0, 1] {
        assert_eq!(
            answer(&mut input).await?,
            json!({"jsonrpc":"2.0","id":id,"result":{"action":"cancel"}})
        );
    }
    assert_eq!(
        answer(&mut input).await?,
        json!({"jsonrpc":"2.0","id":"other",
            "error":{"code":-32601,"message":"unsupported client request"}})
    );
    session.resume();
    assert!(session.open());
    let prompt = json!({"method":"session/prompt"});
    send(session.input().unwrap(), prompt.clone()).await?;
    assert_eq!(answer(&mut input).await?, prompt);
    Ok(())
}

#[tokio::test]
async fn codex_declines_without_pin_or_crossing_request_ids() -> Result<()> {
    let (session, mut out, mut input) = parked("codex", 4096);
    let decline = json!({"decision":"decline"});
    let empty = json!({"permissions":{},"scope":"turn"});
    let cancel = json!({"action":"cancel"});
    let answers = json!({"answers":{}});
    let requests = [
        ("item/fileChange/requestApproval", decline.clone()),
        ("item/commandExecution/requestApproval", decline),
        ("item/permissions/requestApproval", empty),
        ("item/tool/requestUserInput", answers),
        ("mcpServer/elicitation/request", cancel),
    ];
    for (id, (method, result)) in requests.into_iter().enumerate() {
        send(&mut out, json!({"id":id,"method":method})).await?;
        assert_eq!(
            answer(&mut input).await?,
            json!({"jsonrpc":"2.0","id":id,"result":result})
        );
    }
    send(
        &mut out,
        json!({"id":"ignore","method":"item/started",
            "params":{"item":{"type":"commandExecution","id":"tool"}}}),
    )
    .await?;
    assert_eq!(answer(&mut input).await?["error"]["code"], -32601);
    assert!(!session.busy());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn interrupted_and_timed_out_partial_replies_cannot_be_reused() -> Result<()> {
    for expire in [false, true] {
        let (mut session, mut out, mut input) = parked("agy", 1);
        let request = json!({"id":1,"method":"session/request_permission"});
        send(&mut out, request).await?;
        // Reading the first byte establishes that the writer holds stdin.
        let first = timeout(Duration::from_secs(1), input.read_u8()).await??;
        assert_eq!(first, b'{');
        if expire {
            advance(Duration::from_secs(6)).await;
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert!(!session.open());
        }
        session.resume();
        assert!(!session.open());
        assert!(session.input().is_none());
    }
    Ok(())
}

#[tokio::test]
async fn claude_unsolicited_turn_frames_retire_the_session() -> Result<()> {
    for kind in ["assistant", "user", "stream_event", "result"] {
        let (mut session, mut out, mut input) = parked("claude-code", 8);
        send(&mut out, json!({"type":"system","subtype":"status"})).await?;
        send(&mut out, json!({"type":kind})).await?;
        let mut byte = [0];
        let n = timeout(Duration::from_secs(1), input.read(&mut byte)).await??;
        assert_eq!(n, 0);
        session.resume();
        assert!(!session.open());
    }
    Ok(())
}

#[derive(Default)]
struct Hub {
    case: &'static str,
    wake: Arc<tokio::sync::Notify>,
    late: Vec<Value>,
    issued: usize,
    completed: Vec<Value>,
}

async fn reply(
    State(shared): State<Arc<Mutex<Hub>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let wait = {
        let state = shared.lock().unwrap();
        (route == "jobs/claim"
            && state.case == "parked-reply"
            && state.issued == 1
            && state.completed.len() == 1
            && state.late.is_empty())
        .then(|| state.wake.clone())
    };
    if let Some(wake) = wait {
        timeout(Duration::from_secs(7), wake.notified())
            .await
            .expect("late reply while waiting for next claim");
    }
    let mut hub = shared.lock().unwrap();
    let parts: Vec<_> = route.split('/').collect();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => {
            let eligible = hub.issued == hub.completed.len()
                && body["busy_lanes"].as_array().is_none_or(Vec::is_empty);
            let attempt = if eligible && hub.issued < 2 {
                let id = ["first", "second"][hub.issued];
                hub.issued += 1;
                json!({"id":id,"lane":"main","bot":"demo","lease_seconds":60,
                    "config":{"runtime":"antigravity","model":"synthetic",
                        "synthetic_case":hub.case},
                    "conversation":{"id":"room"},
                    "message":{"id":id,"from_actor":"human:test","body":"hello"}})
            } else {
                Value::Null
            };
            json!({"attempt":attempt})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "started"] => json!({"started":true}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "events"] => {
            let last = body["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        ["attempts", "first", "late-reply"] => {
            hub.late.push(body);
            hub.wake.notify_one();
            json!({"woke":true})
        }
        ["attempts", _, "complete"] => {
            hub.completed.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

#[tokio::test]
async fn managed_acp_gets_cancellation_before_the_next_prompt() -> Result<()> {
    managed("parked-permission", "permission cancelled").await
}

#[tokio::test]
async fn a_parked_ask_wakes_the_original_attempt_once_before_the_next_prompt() -> Result<()> {
    managed("parked-reply", "fixture acknowledged").await
}

#[tokio::test]
async fn a_reclaimed_reply_starts_the_next_answer_before_its_first_delta() -> Result<()> {
    managed("parked-prefix", "Deferred note\n\npermission cancelled").await
}

async fn managed(case: &'static str, expected: &str) -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let shared = Arc::new(Mutex::new(Hub {
        case,
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/{*path}", post(reply))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_session":true,"run_timings":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = timeout(
        Duration::from_secs(20),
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
    assert!(result??.status.success());
    let hub = shared.lock().unwrap();
    assert_eq!(hub.completed.len(), 2);
    assert_eq!(hub.completed[0]["text"], "Synthetic reply");
    assert_eq!(hub.completed[1]["outcome"], "completed");
    assert_eq!(hub.completed[1]["text"], expected);
    if case == "parked-reply" {
        assert_eq!(
            hub.late,
            [json!({"text":"Deferred note","asked":["Check the fixture"]})]
        );
    } else {
        assert!(hub.late.is_empty());
    }
    assert_eq!(hub.completed[1]["timings"]["warm"], true);
    Ok(())
}
