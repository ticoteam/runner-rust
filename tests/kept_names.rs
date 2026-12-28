use anyhow::Result;
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::fs;

async fn checkout(jobs: &Jobs, path: &str) -> Result<Value> {
    let row = json!({
        "repo":"local/test", "task_id":"issue", "link_id":"link", "path":path,
        "files":{".gitignore":"scratch/\n", "tracked":"initial"}
    });
    for op in ["seed", "sync", "add"] {
        jobs.worktree(op, &row).await?;
    }
    Ok(row)
}

#[tokio::test]
async fn preservation_notes_survive_reopening_without_marker_history() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let jobs = Jobs::new(tmp.path())?;
    let workspace = tmp.path().join("jobs/workspace");
    let path = "tasks/issue/demo;lib";
    let mut row = checkout(&jobs, path).await?;
    row["files"] = json!({"scratch/notes":"first"});
    row["left_behind"] = json!(true);
    jobs.worktree("edit", &row).await?;
    let removed = jobs.worktree("remove", &row).await?;
    let first = removed["kept_folders"][0].as_str().unwrap();
    let short = first.strip_prefix("tasks/issue/").unwrap();
    assert!(short.starts_with(".left-behind/demo_lib~"));
    assert_eq!(
        removed["restore_source"],
        format!("Kept earlier files in {short}")
    );
    let checkout = workspace.join(path);
    fs::create_dir(&checkout)?;
    fs::write(checkout.join("other"), "second")?;
    row["restore_source"] = json!("recovered locally");
    let restored = jobs.worktree("restore", &row).await?;
    let second = restored["kept_folders"][1].as_str().unwrap();
    let latest = second.strip_prefix("tasks/issue/").unwrap();
    assert_ne!(first, second);
    assert_eq!(
        restored["restore_source"],
        format!("Kept earlier files in {latest}; recovered locally")
    );
    assert_eq!(
        fs::read_to_string(workspace.join(first).join("scratch/notes"))?,
        "first"
    );
    assert_eq!(
        fs::read_to_string(workspace.join(second).join("other"))?,
        "second"
    );
    drop(jobs);

    // Simulate a successful rename without the corresponding history update.
    let record = tmp.path().join("jobs/links/link.json");
    let mut marker: Value = serde_json::from_slice(&fs::read(&record)?)?;
    marker.as_object_mut().unwrap().remove("kept_folders");
    fs::write(record, serde_json::to_vec(&marker)?)?;
    let jobs = Jobs::new(tmp.path())?;
    let retry = jobs.worktree("restore", &row).await?;
    assert_eq!(retry["restore_source"], restored["restore_source"]);
    assert!(retry.get("kept_folders").is_none());
    assert_eq!(fs::read_to_string(checkout.join("tracked"))?, "initial");
    Ok(())
}

#[tokio::test]
async fn rebuildable_ancestor_blocks_restore_before_any_move() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let jobs = Jobs::new(tmp.path())?;
    let path = "tasks/issue/node_modules/nested/lib";
    let row = checkout(&jobs, path).await?;
    jobs.worktree("remove", &row).await?;
    let checkout = tmp.path().join("jobs/workspace").join(path);
    fs::create_dir_all(&checkout)?;
    fs::write(checkout.join("notes"), "earlier")?;
    let failure = jobs.worktree("restore", &row).await.unwrap_err();
    assert!(failure.to_string().contains("rebuildable"));
    assert!(!checkout.parent().unwrap().join(".left-behind").exists());
    assert_eq!(fs::read_to_string(checkout.join("notes"))?, "earlier");
    Ok(())
}
