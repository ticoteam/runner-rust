use anyhow::Result;
use runner_rust::jobs::{Jobs, address, folder, github_origin, safe_path};
use serde_json::{Value, json};
use std::fs;

fn row() -> Value {
    json!({"repo":"owner/repo", "task_id":"t", "link_id":"link", "branch":"feature",
        "path":"tasks/feature","files":{"demo.txt":"first"}})
}

#[test]
fn naming_and_confined_paths() -> Result<()> {
    assert_eq!(folder("Acme/App")?, "Acme__App");
    assert!(folder("https://some.example/team/app.git")?.starts_with("team__app-"));
    assert_eq!(address("Acme/App")?, "https://github.com/Acme/App.git");
    assert!(address("https://user@example.invalid/repo").is_err());
    assert!(address("file://other/repo").is_err());
    assert!(github_origin(
        "ssh://git@github.com/ACME/App.git",
        "acme/app"
    ));
    assert!(!github_origin("https://other.example/acme/app", "acme/app"));
    let root = tempfile::tempdir()?;
    for name in [
        "",
        "../outside",
        "/absolute",
        "tasks/../repos",
        "Repos/a",
        "tree/.git/config",
    ] {
        assert!(safe_path(root.path(), name).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("uncreated", root.path().join("alias"))?;
        assert!(safe_path(root.path(), "alias/child").is_err());
    }
    Ok(())
}

#[tokio::test]
async fn revision_checkout_is_shallow_detached_and_local() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let first = jobs.worktree("seed", &row()).await?;
    jobs.worktree(
        "seed",
        &json!({"repo":"owner/repo","files":{"demo.txt":"later"}}),
    )
    .await?;
    let job = json!({"id":"checkout","assigned_at":"a","command":"cat demo.txt",
        "repo":"owner/repo","revision":first["revision"]});
    let reply = jobs.run(&job).await?;
    assert_eq!(reply["log"], "first");
    let git = temp.path().join("jobs/compute/checkout/work/.git");
    assert!(git.join("shallow").is_file());
    assert!(!git.join("FETCH_HEAD").exists());
    assert!(!fs::read_to_string(git.join("config"))?.contains("remote"));
    assert_eq!(
        fs::read_to_string(git.join("HEAD"))?.trim(),
        first["revision"]
    );
    jobs.acknowledge("checkout", "a")?;
    assert!(!git.exists());
    Ok(())
}

#[tokio::test]
async fn setup_retry_preservation_and_restore() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let mut tree = row();
    let first = jobs.worktree("seed", &tree).await?;
    let sync = jobs.worktree("sync", &tree).await?;
    assert_eq!(sync["head"], first["revision"]);
    tree["setup_command"] = json!("false");
    assert!(jobs.worktree("add", &tree).await.is_err());
    let setup = jobs.worktree("inspect", &tree).await?;
    assert_eq!(setup["checkout_state"], "setup_running");
    assert!(jobs.worktree("add", &tree).await.is_err());
    tree["setup_command"] = json!("true");
    let ready = jobs.worktree("setup", &tree).await?;
    assert_eq!(ready["state"], "present");
    assert_eq!(ready["last_commit"], first["revision"]);
    tree["files"] = json!({"demo.txt":"edited"});
    let edited = jobs.worktree("edit", &tree).await?;
    assert_eq!(edited["dirty"], true);
    assert!(jobs.worktree("remove", &tree).await.is_err());
    let committed = jobs.worktree("commit", &tree).await?;
    assert_eq!(committed["ahead"], 1);
    let backup = jobs.worktree("backup", &tree).await?;
    assert_eq!(backup["backup_head"], committed["last_commit"]);
    tree["busy"] = json!(true);
    assert!(jobs.worktree("remove", &tree).await.is_err());
    tree["busy"] = json!(false);
    let removed = jobs.worktree("remove", &tree).await?;
    assert_eq!(removed["state"], "removed");
    let restored = jobs.worktree("restore", &tree).await?;
    assert_eq!(restored["last_commit"], committed["last_commit"]);
    tree["task_id"] = json!("other");
    assert!(jobs.worktree("remove", &tree).await.is_err());
    Ok(())
}

#[tokio::test]
async fn base_fast_forward_attach_and_config_change_refusal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let mut tree = row();
    jobs.worktree("seed", &tree).await?;
    jobs.worktree("sync", &tree).await?;
    tree["files"] = json!({"new":"updated"});
    let new = jobs.worktree("seed", &tree).await?;
    let sync = jobs.worktree("refresh", &tree).await?;
    assert_eq!(sync["head"], new["revision"]);
    jobs.worktree("add", &tree).await?;
    fs::remove_file(temp.path().join("jobs/links/link.json"))?;
    assert!(jobs.worktree("add", &tree).await.is_err());
    assert_eq!(jobs.worktree("attach", &tree).await?["state"], "present");
    let config = temp
        .path()
        .join("jobs/workspace/repos/owner__repo/.git/config");
    let altered = fs::read_to_string(&config)? + "\n# changed\n";
    fs::write(&config, &altered)?;
    assert!(jobs.worktree("sync", &tree).await.is_err());
    assert!(jobs.worktree("remove", &tree).await.is_err());
    assert_eq!(fs::read_to_string(config)?, altered);
    Ok(())
}
