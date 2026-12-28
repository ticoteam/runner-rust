use anyhow::Result;
use runner_rust::jobs::{Jobs, Probes};
use serde_json::{Value, json};
use std::{fs, future::pending, time::Duration};
use tokio::{sync::oneshot, time::timeout};

fn job(at: &str, command: &str) -> Value {
    json!({"id":"fixture","assigned_at":at,"command":command})
}

async fn must_skip_start() -> Result<bool> {
    panic!("unexpected start request")
}

#[tokio::test]
async fn lost_start_reply_and_lost_end_reply_have_different_recovery() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let row = job("first", "output result ran");
    let lost = jobs
        .run_with_start(&row, || async {
            anyhow::bail!("simulated lost start reply")
        })
        .await;
    assert!(lost.is_err());
    let folder = temp.path().join("jobs/compute/fixture");
    assert!(folder.join("work").is_dir());
    assert!(!folder.join("out/result").exists());
    assert!(jobs.reporting("fixture", "first").is_err());

    let end = jobs.run(&row).await?;
    assert_eq!(end["state"], "done");
    assert_eq!(fs::read_to_string(folder.join("out/result"))?, "ran");
    assert!(jobs.reporting("fixture", "second").is_err());
    let report = jobs.reporting("fixture", "first")?;
    assert!(jobs.busy());
    assert!(jobs.progress().is_empty());
    assert!(!jobs.close(true));
    assert!(jobs.closing());
    assert_eq!(
        jobs.report()["compute_running"],
        json!([{"id":"fixture","assigned_at":"first"}])
    );
    jobs.reconcile(&json!([]))?;
    assert!(jobs.acknowledge("fixture", "first").is_err());
    assert!(Jobs::new(temp.path())?.run(&row).await.is_err());
    drop(report);
    assert!(!jobs.busy());
    let reopened = Jobs::new(temp.path())?;
    let replay = reopened
        .run_with_start(&job("first", "false"), must_skip_start)
        .await?;
    assert_eq!(replay, end);
    reopened.acknowledge("fixture", "first")?;
    assert!(!folder.exists());
    Ok(())
}

#[tokio::test]
async fn stopped_while_awaiting_start_never_runs_or_renews_a_new_assignment() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let worker = jobs.clone();
    let (tx, rx) = oneshot::channel();
    let waiting = tokio::spawn(async move {
        worker
            .run_with_start(&job("old", "output wrong ran"), || async move {
                tx.send(()).unwrap();
                pending().await
            })
            .await
    });
    timeout(Duration::from_secs(5), rx).await??;
    assert!(jobs.progress().is_empty());
    assert!(!jobs.stop_assignment("fixture", "other"));
    jobs.reconcile(&json!([{"id":"fixture","assigned_at":"new"}]))?;
    let stopped = timeout(Duration::from_secs(5), waiting).await???;
    assert_eq!(stopped["state"], "stopped");
    assert!(!temp.path().join("jobs/compute/fixture/out/wrong").exists());
    assert!(jobs.run(&job("old", "true")).await.is_err());
    let next = jobs.run(&job("new", "echo replacement")).await?;
    assert_eq!(next["log"], "replacement\n");
    assert!(jobs.forget("fixture", "old").is_err());
    assert!(jobs.acknowledge("fixture", "old").is_err());
    assert!(jobs.run(&job("old", "true")).await.is_err());
    assert_eq!(jobs.run(&job("new", "false")).await?, next);
    jobs.forget("fixture", "new")?;
    assert!(!temp.path().join("jobs/compute/fixture").exists());
    Ok(())
}

#[tokio::test]
async fn malformed_lists_cannot_prune_and_inactive_stop_has_a_receipt() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let original = jobs.run(&job("a", "echo kept")).await?;
    for list in [
        json!([{"id":"different","assigned_at":12}]),
        json!([{"id":"different","assigned_at":""}]),
        json!([{"id":"different","stop":"no"}]),
        json!([{"id":"different"},{"id":"different"}]),
    ] {
        assert!(jobs.reconcile(&list).is_err());
        assert_eq!(jobs.run(&job("a", "false")).await?, original);
    }
    jobs.reconcile(&json!([{"id":"fixture","assigned_at":"b","stop":true}]))?;
    let row = job("b", "output wrong ran");
    let stopped = jobs.run_with_start(&row, must_skip_start).await?;
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(jobs.run(&row).await?, stopped);
    jobs.reconcile(&json!([]))?;
    assert!(jobs.run(&row).await.is_err());
    assert!(jobs.reporting("fixture", "b").is_err());
    Ok(())
}

#[tokio::test]
async fn start_refusal_and_preparation_failure_cannot_launch_a_process() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let mut row = job("a", "output wrong ran");
    row["files_base64"] = json!("invalid!");
    let failed = jobs.run_with_start(&row, must_skip_start).await?;
    assert_eq!(failed["state"], "failed");
    let stopped = jobs
        .run_with_start(&job("b", "output wrong ran"), || async { Ok(true) })
        .await?;
    assert_eq!(stopped["state"], "stopped");
    assert!(!temp.path().join("jobs/compute/fixture/out/wrong").exists());
    assert_eq!(jobs.run(&job("b", "true")).await?, stopped);
    Ok(())
}

#[tokio::test]
async fn legacy_reruns_in_place_without_a_restart_hold() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    jobs.close(true);
    let row = json!({"id":"fixture","command":"echo one"});
    assert_eq!(jobs.run(&row).await?["log"], "one\n");
    let work = temp.path().join("jobs/compute/fixture/work");
    fs::write(work.join("kept"), b"two\0")?;
    let next = json!({"id":"fixture","command":"cat kept"});
    let second = jobs.run(&next).await?;
    assert_eq!(second["log"], "two");
    assert!(second.get("assigned_at").is_none());
    jobs.close(false);
    jobs.run(&job("new", "true")).await?;
    assert!(jobs.run(&row).await.is_err());
    assert!(jobs.reporting("fixture", "").is_err());
    Ok(())
}

#[tokio::test]
async fn restartable_docker_waits_for_clean_simulated_probe_before_recovery() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let mut probes = Probes {
        docker_bytes: Some(1024),
        ..Probes::default()
    };
    jobs.probes(probes);
    let mut row = job("first", "sleep 15");
    row["docker"] = json!(true);
    row["restartable"] = json!(true);
    let worker = jobs.clone();
    let input = row.clone();
    let child = tokio::spawn(async move { worker.run(&input).await });
    timeout(Duration::from_secs(5), async {
        while jobs.progress().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    child.abort();
    assert!(child.await.unwrap_err().is_cancelled());
    let recovered = Jobs::new(temp.path())?;
    probes.residue = 1;
    recovered.probes(probes);
    assert!(recovered.run(&row).await.is_err());
    probes.residue = 0;
    recovered.probes(probes);
    let cut = recovered.run_with_start(&row, must_skip_start).await?;
    assert_eq!(cut["failure_kind"], "runner_restart");
    recovered.acknowledge("fixture", "first")?;
    let work = temp.path().join("jobs/compute/fixture/work");
    fs::write(work.join("file"), "retained")?;
    let next = recovered.run(&job("second", "cat file")).await?;
    assert_eq!(next["log"], "retained");
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn killed_worker_loses_its_child_and_replays_the_interrupted_assignment() -> Result<()> {
    use std::process::Stdio;
    use tokio::{process::Command, time::sleep};

    const CHILD: &str = "SYNTHETIC_COMPUTE_WORKER";
    let input = job("interrupted", "sleep 20");
    if std::env::var_os(CHILD).is_some() {
        // Re-enter this test in an isolated harness. Only this runtime thread
        // creates a child, and the only job it runs is the fixed sleep above.
        let root = std::env::current_dir()?;
        let jobs = Jobs::new(&root)?;
        tokio::select! {
            result = jobs.run(&input) => panic!("worker ended early: {result:?}"),
            _ = async {
                loop {
                    sleep(Duration::from_millis(10)).await;
                    let children = fs::read_to_string("/proc/thread-self/children").unwrap();
                    if let Ok(pid) = children.trim().parse::<u32>()
                        && fs::read_to_string(format!("/proc/{pid}/comm"))
                            .is_ok_and(|name| name.trim() == "sleep")
                    {
                        fs::write("pid.tmp", pid.to_string()).unwrap();
                        fs::rename("pid.tmp", "pid").unwrap();
                        pending::<()>().await;
                    }
                }
            } => unreachable!(),
        }
    }

    let temp = tempfile::tempdir()?;
    let mut worker = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "killed_worker_loses_its_child_and_replays_the_interrupted_assignment",
            "--test-threads=1",
        ])
        .env_clear()
        .env(CHILD, "1")
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(temp.path())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let pid = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(pid) = fs::read_to_string(temp.path().join("pid")) {
                break pid;
            }
            assert!(worker.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
    .parse::<u32>()?;
    worker.kill().await?;
    timeout(Duration::from_secs(5), async {
        loop {
            match fs::read_to_string(format!("/proc/{pid}/status")) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Ok(s) if s.lines().any(|line| line.starts_with("State:\tZ")) => break,
                _ => sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await?;
    let jobs = Jobs::new(temp.path())?;
    let end = jobs.run_with_start(&input, must_skip_start).await?;
    assert_eq!(end["failure_kind"], "runner_restart");
    assert_eq!(jobs.run(&job("interrupted", "true")).await?, end);
    jobs.acknowledge("fixture", "interrupted")?;
    assert!(!temp.path().join("jobs/compute/fixture").exists());
    Ok(())
}
