//! Local readings and a loopback-only managed hub. No Docker or host probes.
use anyhow::Result;
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};

const GIB: u64 = 1 << 30;

fn plain() -> Value {
    json!({"work_bytes":2 * GIB,"docker_access":false})
}

fn assigned(id: &str) -> Value {
    json!({"id":id,"assigned_at":"first","command":"env","memory_gb":1})
}

async fn unexpected_start() -> Result<bool> {
    panic!("no start should have been requested")
}

#[tokio::test]
async fn plain_requires_both_slice_and_docker_exclusion() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let jobs = Jobs::new(tmp.path())?;
    for fixture in [
        Value::Null,
        json!(false),
        json!({"work_bytes":GIB}),
        json!({"docker_access":false}),
        json!({"work_bytes":0,"docker_access":false}),
        json!({"work_bytes":GIB,"docker_access":false,"swap_bytes":1}),
        json!({"work_bytes":GIB,"docker_access":false,"pids_max":0}),
        json!({"work_bytes":GIB,"docker_access":false,"separate_user":true}),
        json!({"work_bytes":GIB,"docker_access":true}),
    ] {
        jobs.configure_compute(&fixture)?;
        let report = &jobs.report()["readiness"]["compute"];
        assert_eq!(report["plain"], false);
        assert!(!report["why"].as_str().unwrap().is_empty());
        assert!(!jobs.offers_plain());
        assert_eq!(report["docker"], false);
    }
    // v1 plain assignments remain usable when the probe didn't pass.
    assert_eq!(jobs.run(&assigned("legacy")).await?["state"], "done");
    for bad in [
        json!(true),
        json!({"work_bytes":-1}),
        json!({"docker_access":"false"}),
        json!({"command":"true"}),
    ] {
        assert!(jobs.configure_compute(&bad).is_err());
    }
    jobs.configure_compute(&plain())?;
    assert!(jobs.offers_plain());
    let mut docker = assigned("container");
    docker["docker"] = json!(true);
    assert!(
        jobs.run_with_start(&docker, unexpected_start)
            .await
            .is_err()
    );
    jobs.configure_compute(&json!({
        "work_bytes":GIB,"docker_bytes":GIB,"docker_access":true,"residue":1
    }))?;
    assert!(!jobs.offers_plain());
    assert_eq!(jobs.report()["readiness"]["compute"]["docker"], false);
    assert!(
        jobs.run_with_start(&docker, unexpected_start)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn work_slice_reserves_before_start_and_releases_on_cancellation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let jobs = Jobs::new(tmp.path())?;
    let mut fixture = plain();
    fixture["turn_bytes"] = json!(GIB);
    jobs.configure_compute(&fixture)?;
    let worker = jobs.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let first = tokio::spawn(async move {
        worker
            .run_with_start(&assigned("one"), || async move {
                tx.send(()).unwrap();
                std::future::pending().await
            })
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), rx).await??;
    let next = assigned("two");
    assert!(jobs.run_with_start(&next, unexpected_start).await.is_err());
    assert!(!tmp.path().join("jobs/compute/two").exists());
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let receipt = jobs.run(&next).await?;
    assert_eq!(receipt["state"], "done");
    assert_eq!(receipt["log"], "two\n");
    assert_eq!(jobs.run(&assigned("three")).await?["state"], "done");
    Ok(())
}

#[tokio::test]
async fn lost_scope_fails_before_output_and_replays_the_failure() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let jobs = Jobs::new(tmp.path())?;
    let mut fixture = plain();
    fixture["scope_failed"] = json!(true);
    jobs.configure_compute(&fixture)?;
    let mut input = assigned("lost");
    input["command"] = json!("output result should-not-exist");
    let failed = jobs.run(&input).await?;
    assert_eq!(failed["state"], "failed");
    assert!(failed["reason"].as_str().unwrap().contains("memory limit"));
    assert!(!tmp.path().join("jobs/compute/lost/out/result").exists());
    jobs.configure_compute(&plain())?;
    assert_eq!(jobs.run_with_start(&input, unexpected_start).await?, failed);
    Ok(())
}

#[cfg(target_os = "linux")]
mod managed {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::StatusCode,
        routing::{get, post},
    };
    use std::{
        process::Stdio,
        sync::{Arc, Mutex},
        time::Duration,
    };

    #[derive(Default)]
    struct Trace {
        beats: Vec<Value>,
        fetched: bool,
        reports: Vec<Value>,
        success: bool,
    }
    type Shared = Arc<Mutex<Trace>>;

    #[derive(Clone, Copy, PartialEq)]
    enum Hub {
        Current,
        Legacy,
        RejectList,
    }

    async fn exchange(fixture: Value, mode: Hub, docker: bool) -> Result<Trace> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let root = tempfile::tempdir()?;
        let file = root.path().join("runner.json");
        let config = json!({
            "synthetic":true,"capacity":1,"url":format!("http://{}",listener.local_addr()?),
            "integrations":{"compute_jobs_v2":fixture}
        });
        std::fs::write(&file, serde_json::to_vec(&config)?)?;
        let trace = Shared::default();
        let app = Router::new()
            .route(
                "/api/v2/runners/desired",
                get(move || async move {
                    Json(json!({"features":{"readiness_compute_jobs":mode != Hub::Legacy}}))
                }),
            )
            .route(
                "/api/v2/runners/assignments",
                get(|| async { Json(json!([])) }),
            )
            .route(
                "/api/v2/jobs/claim",
                post(|| async { Json(json!({"attempt":null})) }),
            )
            .route(
                "/api/v2/runners/heartbeat",
                post(
                    move |State(t): State<Shared>, Json(body): Json<Value>| async move {
                        let mut t = t.lock().unwrap();
                        t.beats.push(body);
                        if mode == Hub::RejectList && t.beats.len() == 1 {
                            return (
                                StatusCode::UNPROCESSABLE_ENTITY,
                                Json(json!({"detail":"body.capabilities: unknown"})),
                            );
                        }
                        let row = json!({"id":"task","assigned_at":"first","stop":false});
                        (StatusCode::OK, Json(json!({"compute_jobs":[row]})))
                    },
                ),
            )
            .route(
                "/api/v2/runners/compute/task",
                get(move |State(t): State<Shared>| async move {
                    t.lock().unwrap().fetched = true;
                    let mut input = assigned("task");
                    input["docker"] = json!(docker);
                    Json(input)
                })
                .post(
                    |State(t): State<Shared>, Json(body): Json<Value>| async move {
                        t.lock().unwrap().reports.push(body);
                        Json(json!({"stop":false}))
                    },
                ),
            )
            .with_state(trace.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let status = tokio::time::timeout(
            Duration::from_secs(20),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .current_dir(root.path())
                .arg("--config")
                .arg(file)
                .args(["run", "--once"])
                .status(),
        )
        .await??;
        server.abort();
        let mut result = std::mem::take(&mut *trace.lock().unwrap());
        result.success = status.success();
        assert!(result.fetched);
        Ok(result)
    }

    fn offered(beat: &Value, name: &str) -> bool {
        beat["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == name)
    }

    #[tokio::test]
    async fn managed_offer_needs_the_hub_signal_and_local_proof() -> Result<()> {
        for (mode, fixture) in [
            (Hub::Legacy, plain()),
            (Hub::Current, Value::Null),
            (Hub::Current, plain()),
        ] {
            let proved = mode == Hub::Current && !fixture.is_null();
            let run = exchange(fixture, mode, false).await?;
            let beat = &run.beats[0];
            assert!(offered(beat, "compute_jobs_v1"));
            assert_eq!(offered(beat, "compute_jobs_v2"), proved);
            if mode == Hub::Legacy {
                assert!(beat["readiness"].get("compute").is_none());
                assert!(beat.get("compute_running").is_none());
            } else {
                let c = &beat["readiness"]["compute"];
                assert_eq!(c["plain"], proved);
                assert_eq!(c["work_bytes"], if proved { 2 * GIB } else { 32 * GIB });
                assert_eq!(c["docker"], false);
                assert_eq!(beat["compute_running"], json!([]));
            }
            assert!(run.success);
            assert_eq!(run.reports[0]["starting"], true);
            assert_eq!(run.reports[1]["state"], "done");
            assert_eq!(run.reports[1]["log"], "task\n");
        }
        Ok(())
    }

    #[tokio::test]
    async fn unknown_list_retries_without_v2_and_keeps_v1() -> Result<()> {
        let run = exchange(plain(), Hub::RejectList, false).await?;
        assert!(run.success);
        let mut expected = run.beats[0]["capabilities"].as_array().unwrap().clone();
        assert_eq!(expected.pop(), Some(json!("compute_jobs_v2")));
        assert_eq!(run.beats[1]["capabilities"], Value::Array(expected));
        assert!(offered(&run.beats[1], "compute_jobs_v1"));
        Ok(())
    }

    #[tokio::test]
    async fn managed_docker_offer_and_memory_gate_reach_job_start() -> Result<()> {
        let fixture = json!({"work_bytes":GIB,"docker_access":true,"docker_bytes":GIB});
        let run = exchange(fixture, Hub::Current, true).await?;
        assert!(run.success);
        let beat = &run.beats[0];
        assert!(!offered(beat, "compute_jobs_v2"));
        assert_eq!(beat["readiness"]["compute"]["docker"], true);
        assert_eq!(run.reports[1]["log"], "task\ntico-task\n");
        for (fixture, docker) in [
            (plain(), true),
            (json!({"work_bytes":GIB - 1,"docker_access":false}), false),
        ] {
            let denied = exchange(fixture, Hub::Current, docker).await?;
            assert!(offered(&denied.beats[0], "compute_jobs_v2"));
            assert!(denied.reports.is_empty());
            assert!(!denied.success);
        }
        Ok(())
    }
}
