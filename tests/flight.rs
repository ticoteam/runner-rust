//! Independent, synthetic recorder, export and hub contract exercises.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    routing::{get, post},
};
use runner_rust::state::{Store, flight};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

fn rows(dir: &Path) -> Result<Vec<Value>> {
    Ok(fs::read_to_string(dir.join("flight.ndjson"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

#[tokio::test(start_paused = true)]
async fn clocks_are_scoped_to_a_claim_and_to_a_directory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let a = Store(root.path().to_owned());
    let b = Store(other.path().to_owned());
    let guard = flight::start(&a);
    let idle = flight::start(&b);
    let mark = |name| flight::mark(&a, "item", name);
    mark("placed");
    flight::mark(&a, "-", "heard");
    tokio::time::advance(Duration::from_millis(7)).await;
    mark("claimed");
    mark("claude_spawned");
    mark("claude_result");
    flight::fact(&a, "item", "warm", json!(false));
    flight::fact(&a, "item", "warm", json!(true));
    flight::fact(&a, "item", "transcript_bytes", json!(100));
    flight::fact(&a, "item", "prompt", json!("private"));
    flight::model_calls(&a, "item", 3);
    flight::model_calls(&a, "item", 8);
    tokio::time::advance(Duration::from_secs(60)).await;
    mark("claude_spawned");
    mark("claude_result");
    mark("private");
    assert!(flight::timings(&a, "item").is_none());
    flight::set_timings(&a, true);
    flight::set_timings(&b, true);
    assert!(flight::timings(&b, "item").is_none());
    let snap = flight::timings(&a, "item").unwrap();
    assert_eq!(
        snap["phases"],
        json!({"claimed":0,"claude_spawned":0,"claude_result":60_000})
    );
    assert_eq!(snap["warm"], false);
    assert_eq!(snap["transcript_bytes"], 100);
    assert_eq!(snap["model_calls"], 11);
    assert!(snap["claimed_at"].is_f64());
    assert!(snap.get("heard_ms").is_none() && snap.get("prompt").is_none());
    flight::end(&a, "item", "demo", "claude", "completed", true);
    assert!(flight::timings(&a, "item").is_none());
    flight::end(&a, "item", "demo", "claude", "completed", true);
    mark("claimed");
    flight::end(&a, "item", "demo", "pi", "failed", false);
    drop(guard);
    drop(idle);
    assert_eq!(rows(other.path())?.len(), 1);
    let lines = rows(root.path())?;
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["kind"], "runner.start");
    assert_eq!(lines[1]["heard_ms"], 7);
    assert_eq!(lines[1]["phases"]["done"], 60000);
    assert_eq!(lines[1]["settled"], true);
    assert!(lines[1].get("claimed_at").is_none());
    assert!(lines[2].get("heard_ms").is_none());
    assert!(lines[2].get("warm").is_none());
    Ok(())
}

#[test]
fn slow_calls_and_export_reveal_only_their_own_fields() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let guard = flight::start(&store);
    for (ok, ms) in [(true, 999), (true, 1000), (false, 1)] {
        store.flight(
            "runner.heartbeat",
            json!({"ok":ok,"ms":ms,"tries":2,"code":"busy","status":503,
            "detail":"private","bot":"private","v":99,"kind":"private","ts":0}),
        )?;
    }
    let folder = dir.path().join("private").join("demo");
    let args = ["-c", "helper=private", "log", "--since=private"];
    for (ms, fault) in [
        (1999, None),
        (2000, None),
        (1, Some("stopped")),
        (1, Some("timeout")),
    ] {
        flight::git(&folder, &args, ms, None, fault);
    }
    drop(guard);
    let records = rows(dir.path())?;
    assert_eq!(records.len(), 5);
    assert_eq!(records[1]["ms"], 1000);
    assert_eq!(records[2]["ok"], false);
    assert_eq!(records[3]["verb"], "log");
    assert_eq!(records[3]["repo"], "demo");
    assert_eq!(records[4]["fault"], "timeout");
    assert!(records[4]["code"].is_null());
    for record in &records {
        assert_eq!(record["v"], 1);
        assert!(record["ts"].as_f64().unwrap() > 0.0);
        assert!(!record.to_string().contains("private"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(dir.path().join("flight.ndjson"))?.mode() & 0o777,
            0o600
        );
    }
    let ts = chrono::Utc::now().timestamp();
    fs::write(
        dir.path().join("flight.ndjson.1"),
        format!(
            "{}\n{}",
            json!({"kind":"runner.process","cpu_user_ms":3,"turns":7,"repo":"private","ts":ts}),
            json!({"kind":"runner.turn","settled":true,"warm":true,"heard_ms":11,"model_calls":1,
            "transcript_bytes":120,"bot":"private/path","ts":ts,"argv":["private"],
            "phases":{"model_done":90,"private":1,"scrubbed":900,"finished":900}})
        ),
    )?;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tico-runner"))
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .args(["flight", "summary", "--json", "--dir"])
        .arg(dir.path())
        .output()?;
    ensure!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout)?;
    assert!(!result.to_string().contains("private"));
    let records = result["records"].as_array().unwrap();
    assert_eq!(records[0]["ms"], 2000);
    let row = |kind: &str| records.iter().find(|v| v["kind"] == kind).unwrap();
    assert_eq!(row("runner.process")["cpu_user_ms"], 3);
    assert_eq!(row("runner.turn")["transcript_bytes"], 120);
    assert_eq!(row("runner.turn")["phases"].as_object().unwrap().len(), 3);
    assert_eq!(row("runner.turn")["warm"], true);
    assert_eq!(row("runner.turn")["settled"], true);
    assert_eq!(row("runner.turn")["heard_ms"], 11);
    assert_eq!(row("runner.turn")["model_calls"], 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_bad_destination_never_stops_a_turn_or_modifies_a_link_target() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("flight.ndjson");
    let target = dir.path().join("untouched");
    fs::write(&target, b"fixture")?;
    for hard in [true, false] {
        if hard {
            fs::hard_link(&target, &path)?;
        } else {
            std::os::unix::fs::symlink(&target, &path)?;
        }
        let store = Store(dir.path().to_owned());
        let guard = flight::start(&store);
        store.flight("runner.heartbeat", json!({"ok":false}))?;
        drop(guard);
        assert_eq!(fs::read(&target)?, b"fixture");
        fs::remove_file(&path)?;
    }
    Ok(())
}

#[tokio::test]
async fn the_hub_feature_and_the_local_writer_are_independent() -> Result<()> {
    for (local, feature) in [(true, false), (false, true)] {
        let root = tempfile::tempdir()?;
        let completion = Arc::new(Mutex::new(Value::Null));
        let sink = completion.clone();
        let queue = Arc::new(Mutex::new(Some(json!({
            "id":"item","bot":"demo","lane":"chat","conversation":{"id":"chat"},
            "config":{"runtime":"claude","model":"synthetic","synthetic_case":"flight-metrics"},
            "start_reservation_seconds":180,
            "message":{"id":"m","body":"private-input","from_actor":"human:fixture"}
        }))));
        let app = Router::new()
            .route("/api/v2/runners/assignments",get(||async{Json(json!([{"bot":"demo","config":{"runtime":"claude"}}]))}))
            .route("/api/v2/runners/desired",get(move ||async move{Json(json!({"features":{"run_timings":feature}}))}))
            .route("/api/v2/runners/heartbeat",post(||async{Json(json!({"performance":false,"start_places":true}))}))
            .route("/api/v2/jobs/claim",post(move || async move {Json(json!({"attempt":queue.lock().unwrap().take()}))}))
            .route("/api/v2/attempts/item/start-place",post(||async{Json(json!({"reserved":true}))}))
            .route("/api/v2/attempts/item/started",post(||async{Json(json!({"started":true}))}))
            .route("/api/v2/attempts/item/events",post(|Json(body):Json<Value>|async move{
                Json(json!({"ack_seq":body["events"].as_array().unwrap().last().unwrap()["seq"]}))
            }))
            .route("/api/v2/attempts/item/complete",post(move |Json(body):Json<Value>|async move{
                *sink.lock().unwrap() = body;
                Json(json!({"accepted":true}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let cfg = root.path().join("config.json");
        fs::write(&cfg,json!({"url":format!("http://{}",listener.local_addr()?),"synthetic":true,"capacity":1}).to_string())?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let output = timeout(
            Duration::from_secs(20),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .env("TICO_FLIGHT_RECORDER", if local { "1" } else { "0" })
                .kill_on_drop(true)
                .arg("--config")
                .arg(&cfg)
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        server.abort();
        ensure!(output.status.success(), "synthetic run failed");
        let body = completion.lock().unwrap().clone();
        assert_eq!(body["outcome"], "completed");
        let state = root.path().join("runner-state");
        assert_eq!(state.join("flight.ndjson").exists(), local);
        assert_eq!(body["timings"].is_object(), feature);
        let timing = if local {
            let lines = rows(&state)?;
            let row = lines
                .into_iter()
                .find(|line| line["kind"] == "runner.turn")
                .unwrap();
            assert_eq!(row["settled"], true);
            for phase in [
                "saved",
                "flushed",
                "first_delta_posted",
                "complete_posted",
                "done",
            ] {
                assert!(row["phases"][phase].is_u64(), "missing {phase}");
            }
            row
        } else {
            assert!(body["timings"]["claimed_at"].is_f64());
            assert!(body["timings"]["phases"].get("saved").is_none());
            body["timings"].clone()
        };
        assert!(!timing.to_string().contains("private-input"));
        assert_eq!(timing["warm"], false);
        assert_eq!(timing["model_calls"], 3);
        assert_eq!(body["text"], "Synthetic reply");
        for phase in [
            "claimed",
            "start_asked",
            "prepared",
            "placed",
            "skills_ready",
            "acknowledged",
            "claude_spawned",
            "harness_spawned",
            "claude_init",
            "first_output",
            "first_text",
            "claude_result",
            "model_done",
            "finished",
        ] {
            assert!(timing["phases"][phase].is_u64(), "missing {phase}");
        }
    }
    Ok(())
}
