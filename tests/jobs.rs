use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use runner_rust::jobs::{Jobs, LeaseLost, Probes, SideJobs, assignment_key, backoff};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read, time::Duration};

fn job(id: &str, command: &str) -> Value {
    json!({"id":id,"assigned_at":"a","command":command})
}

async fn running(jobs: &Jobs, id: &str) {
    for _ in 0..1000 {
        if jobs.progress().iter().any(|r| r["id"] == id) {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("job never entered active set")
}

fn spawn(jobs: &Jobs, input: Value) -> tokio::task::JoinHandle<Result<Value>> {
    let jobs = jobs.clone();
    tokio::spawn(async move { jobs.run(&input).await })
}

#[tokio::test]
async fn receipt_survives_restart_and_replays_until_matching_ack() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let original = jobs.run(&job("fixture", "echo retained")).await?;
    assert_eq!(original["state"], "done");
    assert_eq!(original["log"], "retained\n");
    drop(jobs);
    let recovered = Jobs::new(temp.path())?;
    assert!(recovered.acknowledge("fixture", "other").is_err());
    assert_eq!(recovered.run(&job("fixture", "false")).await?, original);
    recovered.acknowledge("fixture", "a")?;
    recovered.acknowledge("fixture", "a")?;
    let mut next = job("fixture", "false");
    next["assigned_at"] = json!("b");
    assert_eq!(recovered.run(&next).await?["exit_code"], 1);
    assert_ne!(
        assignment_key("start", "fixture", "a"),
        assignment_key("start", "fixture", "b")
    );
    assert_ne!(
        assignment_key("start", "fixture", "a"),
        assignment_key("end", "fixture", "a")
    );
    Ok(())
}

#[tokio::test]
async fn restart_hold_reassignment_and_stop_are_per_job() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let a = spawn(&jobs, job("a", "sleep 60"));
    running(&jobs, "a").await;
    assert!(jobs.busy() && jobs.holds_restart());
    assert!(jobs.run(&job("a", "true")).await.is_err());
    assert!(jobs.close(true));
    assert!(jobs.run(&job("b", "true")).await.is_err());
    let mut short = job("b", "sleep 60");
    short["restartable"] = json!(true);
    let b = spawn(&jobs, short);
    running(&jobs, "b").await;
    assert_eq!(jobs.report()["compute_running"][0]["id"], "a");
    assert_eq!(jobs.report()["compute_running"][1]["id"], "b");
    jobs.reconcile(&json!([{"id":"a","assigned_at":"other"},{"id":"b"}]))?;
    assert_eq!(a.await??["state"], "stopped");
    assert!(!jobs.holds_restart());
    assert!(jobs.stop("b"));
    assert_eq!(b.await??["state"], "stopped");
    assert!(!jobs.busy());
    jobs.reconcile(&json!([]))?;
    assert!(!temp.path().join("jobs/compute/b").exists());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn missed_lease_and_cancelled_future_never_repeat_command() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let mut input = job("lease", "sleep 60");
    input["restartable"] = json!(true);
    let child = spawn(&jobs, input.clone());
    running(&jobs, "lease").await;
    tokio::time::advance(Duration::from_secs(1300)).await;
    assert!(!jobs.renew("lease", "wrong"));
    assert!(jobs.renew("lease", "a"));
    tokio::time::advance(Duration::from_secs(1600)).await;
    assert!(child.await?.unwrap_err().is::<LeaseLost>());
    assert_eq!(jobs.run(&input).await?["failure_kind"], "runner_restart");
    jobs.acknowledge("lease", "a")?;
    assert!(temp.path().join("jobs/compute/lease/work").is_dir());
    let other = spawn(&jobs, job("abort", "sleep 60"));
    running(&jobs, "abort").await;
    other.abort();
    assert!(other.await.unwrap_err().is_cancelled());
    let next = Jobs::new(temp.path())?;
    assert_eq!(
        next.run(&job("abort", "true")).await?["failure_kind"],
        "runner_restart"
    );
    Ok(())
}

#[tokio::test]
async fn simulated_docker_gate_pressure_and_limits() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let mut docker = job("container", "sleep 60");
    docker["docker"] = json!(true);
    let mut probes = Probes {
        work_bytes: Some(100),
        docker_bytes: Some(50),
        residue: 1,
    };
    jobs.probes(probes);
    assert!(jobs.run(&docker).await.is_err());
    probes.residue = 0;
    jobs.probes(probes);
    let container = spawn(&jobs, docker.clone());
    running(&jobs, "container").await;
    docker["id"] = json!("another");
    assert!(jobs.run(&docker).await.is_err());
    let mut big = job("large", "sleep 60");
    big["disk_gb"] = json!(1);
    let large = spawn(&jobs, big);
    running(&jobs, "large").await;
    let sizes = BTreeMap::from([("large".to_string(), 3 << 30)]);
    assert_eq!(jobs.pressure(100 << 30, 80 << 30, &sizes), None);
    assert_eq!(
        jobs.pressure(100 << 30, 1, &sizes).as_deref(),
        Some("large")
    );
    assert_eq!(jobs.pressure(100 << 30, 1, &sizes), None);
    assert_eq!(large.await??["failure_kind"], "disk_quota");
    assert_eq!(
        jobs.pressure(100 << 30, 1, &sizes).as_deref(),
        Some("container")
    );
    assert_eq!(container.await??["failure_kind"], "host_disk_pressure");
    let timed = jobs
        .run(&json!({"id":"timeout","hours":0,"command":"sleep 60"}))
        .await?;
    assert_eq!(timed["state"], "failed");
    assert!(timed["assigned_at"].is_null());
    let memory = jobs
        .run(&json!({"id":"memory","memory_gb":0,"command":"true"}))
        .await?;
    assert_eq!(memory["state"], "failed");
    Ok(())
}

#[tokio::test]
async fn archive_round_trip_tail_and_literal_arguments() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let text = "a".repeat(20_000) + "last";
    let first = jobs
        .run(&job("a", &format!("output nested/data {text}")))
        .await?;
    let encoded = first["output_base64"].as_str().unwrap();
    let mut archive = tar::Archive::new(GzDecoder::new(std::io::Cursor::new(
        STANDARD.decode(encoded)?,
    )));
    let mut data = String::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_file() {
            entry.read_to_string(&mut data)?;
        }
    }
    assert_eq!(data, text);
    let mut next = job("b", "cat nested/data");
    next["files_base64"] = json!(encoded);
    let read = jobs.run(&next).await?;
    assert_eq!(read["log"].as_str().unwrap().len(), 16_000);
    assert!(read["log"].as_str().unwrap().ends_with("last"));
    assert_eq!(
        jobs.run(&job("c", "echo $HOME && false")).await?["log"],
        "$HOME && false\n"
    );
    assert_eq!(jobs.run(&job("d", "env")).await?["log"], "d\n");
    assert_eq!(jobs.run(&job("e", "cat ../x")).await?["state"], "failed");
    assert!(jobs.run(&job("../escape", "true")).await.is_err());
    Ok(())
}

#[tokio::test]
async fn importer_hints_recovery_and_crash_reports() -> Result<()> {
    let mut side = SideJobs::default();
    let input = json!({"importers":[{"source":"zoom"},{"source":"other"}],"close":true});
    let answer = side.tick(0, &input).await?;
    assert_eq!(answer["services"]["importers"]["sources"], json!(["zoom"]));
    assert_eq!(answer["services"]["close-calls"]["running"], true);
    assert!(!side.poll_due(59, false, true));
    assert!(side.poll_due(60, false, true));
    let mut pushed = input.clone();
    pushed["pushed"] = json!(true);
    side.tick(60, &pushed).await?;
    assert!(!side.poll_due(359, false, true));
    assert!(side.poll_due(360, false, true));
    assert!(side.poll_due(61, true, true));
    let crash = side
        .tick(62, &json!({"crash":"importers","pushed":true}))
        .await?;
    assert_eq!(crash["reports"][0]["path"], "imports/sources/zoom/status");
    assert_eq!(crash["services"]["importers"]["retry_at"], 72);
    assert_eq!(
        side.tick(72, &pushed).await?["services"]["importers"]["running"],
        true
    );
    let stale = side.tick(73, &json!({"hinted":true,"status":503})).await?;
    assert_eq!(stale["services"]["importers"]["running"], true);
    let refused = side.tick(74, &json!({"status":403})).await?;
    assert_eq!(refused["services"]["importers"]["running"], false);
    side.shutdown().await;
    assert_eq!(backoff(1, 0, 10), (11, 300));
    assert_eq!(backoff(1, 120, 10), (0, 10));
    assert_eq!(backoff(0, 0, 10), (0, 5));
    Ok(())
}
