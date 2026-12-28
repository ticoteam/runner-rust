use super::*;
use std::time::{Duration, SystemTime};

const NOTE: &str = "notes/task draft";
const ORIGINAL: &[u8] = b"draft A\n";
const EDITED: &[u8] = b"draft B\n";

async fn fixture(row: &Value) -> Result<(tempfile::TempDir, Tree)> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let repo = Repository::new(&jobs.root, "acme/demo")?;
    let files = json!({"-first":"one",(NOTE):"draft A\n"});
    repo.seed(&json!({"files":files})).await?;
    repo.sync().await?;
    let mut tree = Tree::load(&jobs.root, repo, row).await?;
    tree.add("add", row).await?;
    let note = tree.dir.join(NOTE);
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    set_modified(&note, old)?;
    assert!(tree.status().await?.is_empty());
    Ok((temp, tree))
}

fn set_modified(path: &Path, modified: SystemTime) -> Result<()> {
    let file = fs::File::options().write(true).open(path)?;
    file.set_modified(modified)?;
    Ok(())
}

fn edit(dir: &Path) -> Result<()> {
    let note = dir.join(NOTE);
    let modified = note.metadata()?.modified()?;
    assert_eq!(fs::read(&note)?, ORIGINAL);
    assert_eq!(ORIGINAL.len(), EDITED.len());
    fs::write(&note, EDITED)?;
    set_modified(&note, modified)?;
    assert_eq!(note.metadata()?.modified()?, modified);
    Ok(())
}

async fn expect_preserved(tree: &mut Tree, row: &Value) -> Result<()> {
    let registration = tree.registration()?;
    let error = tree
        .remove_with(row, false, async |dir| edit(dir))
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "tracked bytes changed during cleanup");
    assert_eq!(fs::read(tree.dir.join(NOTE))?, EDITED);
    assert_eq!(tree.registration()?, registration);
    let marker = read::<Marker>(&tree.file)?.unwrap();
    assert_eq!(marker.checkout_state, "ready");
    assert_eq!(tree.verify().await?, marker.expected_head);
    Ok(())
}

#[tokio::test]
async fn closed_task_keeps_equal_length_late_edit_with_restored_mtime() -> Result<()> {
    let row = json!({"task_closed":true});
    let (_temp, mut tree) = fixture(&row).await?;
    expect_preserved(&mut tree, &row).await
}

#[tokio::test]
async fn release_keeps_late_edit_hidden_from_git_status() -> Result<()> {
    let row = json!({"release":true,"task_closed":false});
    let (_temp, mut tree) = fixture(&row).await?;
    let args = ["update-index", "--assume-unchanged", "--", NOTE];
    git(&tree.dir, &args).await?;
    expect_preserved(&mut tree, &row).await?;
    assert!(tree.status().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn clean_eligible_checkout_and_registration_are_removed() -> Result<()> {
    let row = json!({"task_closed":true});
    let (_temp, mut tree) = fixture(&row).await?;
    let registration = tree.registration()?;
    tree.remove(&row).await?;
    assert!(!tree.dir.try_exists()?);
    assert!(!registration.try_exists()?);
    let marker = read::<Marker>(&tree.file)?.unwrap();
    assert_eq!(marker.checkout_state, "removed");
    Ok(())
}
