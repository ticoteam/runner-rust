//! Each assistant message is one model request. Its price depends on its own
//! prompt size, so the turn reports every request as well as the totals.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    meter::{Features, Meter},
    providers::{Adapter, Effect},
};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const PRICED: Features = Features {
    usage_requests: true,
    usage_request_main: false,
    usage_cache_writes: true,
    usage_cache_write_1h: false,
};

fn message(usage: Value) -> Value {
    json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop",
        "content":[{"type":"text","text":"Synthetic reply"}],"usage":usage}})
}

/// Run one turn's frames through the adapter and the turn's own meter.
fn usage(frames: &[Value], features: Features) -> Option<Value> {
    let settings = json!({"runtime":"pi","model":"tico-medium-1.0"});
    let mut meter = Meter::default();
    meter.begin(&settings);
    let mut pi = Adapter::new("pi", settings).unwrap();
    pi.begin("hello");
    for frame in frames {
        for effect in pi.receive(frame.clone()) {
            if let Effect::Event(event) = effect
                && event["kind"] == "tokens"
            {
                meter.record(&event);
            }
        }
    }
    meter.finish(features)
}

#[test]
fn each_assistant_message_is_one_request_and_the_requests_add_up_to_the_totals() {
    let first = json!({"input":5_000,"cacheRead":115_000,"output":2_000});
    let second = json!({"input":1_000,"cacheRead":50_000,"cacheWrite":400,"output":800});
    let frames = [
        // A live sample and the closing copy describe the same request.
        json!({"type":"message_update","usage":first}),
        message(first.clone()),
        json!({"type":"turn_end","message":{"role":"assistant","usage":first}}),
        json!({"type":"message_end","message":{"role":"toolResult","usage":first}}),
        message(second),
        json!({"type":"agent_settled"}),
    ];
    let report = usage(&frames, PRICED).unwrap();
    let part = &report["segments"][0];
    assert_eq!(report["segments"].as_array().unwrap().len(), 1);
    assert_eq!(
        part["requests"],
        json!([[5_000, 115_000, 2_000], [1_400, 50_000, 800]])
    );
    for row in [&report, part] {
        assert_eq!(row["input_tokens"], 6_000);
        assert_eq!(row["cached_tokens"], 165_000);
        assert_eq!(row["cache_write_tokens"], 400);
        assert_eq!(row["output_tokens"], 2_800);
    }

    // An older server gets the same tokens with the writes left in input.
    let legacy = usage(&frames, Features::default()).unwrap();
    assert_eq!(legacy["input_tokens"], 6_400);
    assert_eq!(legacy["cached_tokens"], 165_000);
    assert_eq!(legacy["output_tokens"], 2_800);
    for row in [&legacy, &legacy["segments"][0]] {
        assert!(row.get("requests").is_none());
        assert!(row.get("cache_write_tokens").is_none());
    }
}

#[test]
fn usage_names_and_number_forms_all_count_toward_the_same_request() {
    for (fields, request) in [
        (
            json!({"promptTokens":"7","output":0,"completion_tokens":3}),
            [7, 0, 3],
        ),
        (
            json!({"input":5,"cacheRead":4,"cacheWrite":1,"output":2}),
            [6, 4, 2],
        ),
        (
            json!({"input_tokens":5.0,"cache_read":" 4 ","cache_write":1.9,"output_tokens":"2"}),
            [6, 4, 2],
        ),
        (
            json!({"input":-5,"prompt_tokens":8,"cachedTokens":null,"outputTokens":true}),
            [8, 0, 1],
        ),
    ] {
        let report = usage(&[message(fields.clone())], PRICED).unwrap();
        let part = &report["segments"][0];
        assert_eq!(part["requests"], json!([request]), "{fields}");
        assert_eq!(part["cached_tokens"], request[1], "{fields}");
        assert_eq!(part["output_tokens"], request[2], "{fields}");
    }
}

#[test]
fn only_a_request_that_used_tokens_is_priced_after_a_gateway_failure() {
    let failed = |provider: &str, text: &str, usage: Value| {
        json!({"type":"message_end","message":{"role":"assistant","provider":provider,
            "stopReason":"error","errorMessage":"fixture fault","usage":usage,
            "content":[{"type":"text","text":text}]}})
    };
    let spent = json!({"input":9,"output":1});
    let nothing = json!({"input":0,"output":0});
    assert!(usage(&[failed("tico", "", nothing)], PRICED).is_none());
    // The pinned host returns a broken reply before it reads its usage.
    assert!(usage(&[failed("tico", "Partial", spent.clone())], PRICED).is_none());
    for provider in ["tico", "openrouter"] {
        let report = usage(&[failed(provider, "", spent.clone())], PRICED).unwrap();
        assert_eq!(report["segments"][0]["requests"], json!([[9, 0, 1]]));
    }
}

#[derive(Default)]
struct Hub {
    given: bool,
    completions: Vec<Value>,
}

type Shared = Arc<Mutex<Hub>>;

async fn route(
    State(hub): State<Shared>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let parts: Vec<_> = path.split('/').collect();
    let mut hub = hub.lock().unwrap();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] if !std::mem::replace(&mut hub.given, true) => json!({"attempt":{
            "id":"priced","bot":"ops","lane":"main","conversation":{"id":"room"},
            "lease_seconds":60.0,
            "message":{"id":"priced","from_actor":"human:fixture","body":"hello"},
            "config":{"runtime":"pi","model":"fixture","synthetic_case":"pi-requests"}
        }}),
        ["jobs", "claim"] => json!({"attempt":null}),
        ["attempts", _, "started"] => json!({"started":true}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "events"] => {
            json!({"ack_seq":body["events"].as_array().unwrap().last().unwrap()["seq"]})
        }
        ["attempts", _, "complete"] => {
            hub.completions.push(body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

/// Run the shipped command once and return the only completion it sends.
async fn managed(features: Value) -> Result<Value> {
    let root = tempfile::tempdir()?;
    let hub = Shared::default();
    let desired = json!({"features":features});
    let app = Router::new()
        .route("/api/v2/{*path}", post(route))
        .route(
            "/api/v2/runners/desired",
            get(move || async move { Json(desired) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let config = root.path().join("runner.json");
    std::fs::write(
        &config,
        json!({"synthetic":true,"capacity":1,
            "url":format!("http://{}", listener.local_addr()?)})
        .to_string(),
    )?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(30),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .arg("--config")
            .arg(&config)
            .args(["run", "--once"])
            .output(),
    )
    .await;
    server.abort();
    ensure!(output??.status.success(), "the runner failed");
    let mut hub = hub.lock().unwrap();
    ensure!(hub.completions.len() == 1, "{:?}", hub.completions);
    hub.completions.pop().context("missing completion")
}

#[tokio::test]
async fn a_managed_turn_completes_with_every_request_only_when_the_hub_reads_them() -> Result<()> {
    let body = managed(json!({"usage_requests":true,"usage_cache_writes":true})).await?;
    assert_eq!(body["outcome"], "completed", "{body}");
    assert_eq!(body["text"], "Synthetic reply");
    let usage = &body["usage"];
    assert_eq!(usage["input_tokens"], 6_000, "{usage}");
    assert_eq!(usage["cached_tokens"], 165_000);
    assert_eq!(usage["cache_write_tokens"], 400);
    assert_eq!(usage["output_tokens"], 2_800);
    assert_eq!(
        usage["segments"][0]["requests"],
        json!([[5_000, 115_000, 2_000], [1_400, 50_000, 800]])
    );

    let legacy = managed(json!({})).await?;
    let usage = &legacy["usage"];
    assert_eq!(legacy["outcome"], "completed", "{legacy}");
    assert_eq!(usage["input_tokens"], 6_400, "{usage}");
    assert_eq!(usage["cached_tokens"], 165_000);
    assert_eq!(usage["output_tokens"], 2_800);
    assert!(usage["segments"][0].get("requests").is_none());
    assert!(usage["segments"][0].get("cache_write_tokens").is_none());
    Ok(())
}
