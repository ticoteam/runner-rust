use super::*;
use crate::jobs::{Checkouts, Jobs};
use serde_json::json;

struct Fixture {
    temp: tempfile::TempDir,
    base: PathBuf,
    git_dir: PathBuf,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let jobs = Jobs::new(temp.path())?;
        let row = json!({"repo":"team/bot","files":{"AGENTS.md":"first"}});
        jobs.worktree("seed", &row).await?;
        jobs.worktree("repair", &row).await?;
        let base = Repository::new(&jobs.root, "team/bot")?.base;
        let git_dir = base.join(".git");
        Ok(Self {
            temp,
            base,
            git_dir,
        })
    }

    fn config(&self) -> PathBuf {
        self.git_dir.join("config")
    }

    fn pending(&self) -> PathBuf {
        self.git_dir.join("config.lock")
    }

    fn backups(&self) -> Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.git_dir)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(BACKUP) {
                found.push(entry.path());
            }
        }
        Ok(found)
    }
}

#[tokio::test]
async fn lock_excludes_git_until_one_install_keeps_the_old_text_and_mode() -> Result<()> {
    let f = Fixture::new().await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(f.config(), Permissions::from_mode(0o600))?;
    }
    let old = fs::read(f.config())?;
    let mut next = old.clone();
    next.extend_from_slice(b"[repair]\n\tinstalled = true\n");

    let held = ConfigLock::acquire(&f.git_dir)?;
    assert!(git(&f.base, &["config", "owner.edit", "x"]).await.is_err());
    assert_eq!(fs::read(f.config())?, old);
    let name = held.install(&old, &next)?;
    assert_eq!(fs::read(f.config())?, next);
    assert!(!f.pending().exists());
    assert_eq!(f.backups()?, [f.git_dir.join(name)]);
    assert_eq!(fs::read(&f.backups()?[0])?, old);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [f.config(), f.backups()?.remove(0)] {
            assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
        }
    }
    git(&f.base, &["config", "owner.edit", "later"]).await?;
    assert_eq!(git(&f.base, &["config", "repair.installed"]).await?, "true");
    Ok(())
}

#[tokio::test]
async fn late_lock_and_completed_edit_both_survive_a_refused_install() -> Result<()> {
    let f = Fixture::new().await?;
    let old = fs::read(f.config())?;
    // The writer's lock appears after the last scan.
    check_locks(&f.git_dir)?;
    fs::write(f.pending(), "pending edit")?;
    let refusal = ConfigLock::acquire(&f.git_dir).err().unwrap();
    assert!(refusal.to_string().contains("config.lock"));
    assert_eq!(fs::read_to_string(f.pending())?, "pending edit");
    assert_eq!(fs::read(f.config())?, old);
    fs::remove_file(f.pending())?;

    // The writer finishes between the snapshot and our lock.
    git(&f.base, &["config", "owner.edit", "saved"]).await?;
    let edited = fs::read(f.config())?;
    let refusal = ConfigLock::acquire(&f.git_dir)?
        .install(&old, &old)
        .unwrap_err();
    assert!(refusal.to_string().contains("changed during repair"));
    assert_eq!(fs::read(f.config())?, edited);
    assert!(f.backups()?.is_empty());
    assert!(!f.pending().exists());
    git(&f.base, &["config", "owner.edit", "again"]).await?;
    Ok(())
}

#[tokio::test]
async fn dropping_a_lost_lock_leaves_the_new_owners_file() -> Result<()> {
    let f = Fixture::new().await?;
    let old = fs::read(f.config())?;
    let held = ConfigLock::acquire(&f.git_dir)?;
    // Someone cleared the lock by hand and another writer took the name.
    // Keep the first inode in use so the second file cannot reuse it.
    fs::rename(f.pending(), f.git_dir.join("cleared"))?;
    fs::write(f.pending(), "another writer")?;
    assert!(held.install(&old, &old).is_err());
    assert_eq!(fs::read_to_string(f.pending())?, "another writer");
    assert_eq!(fs::read(f.config())?, old);
    assert!(f.backups()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn managed_turn_restores_only_with_repair_enabled_and_keeps_owner_settings() -> Result<()> {
    let f = Fixture::new().await?;
    let turns = Checkouts::default();
    let sealed = fs::read(f.config())?;
    let mut attempt = json!({"bot":"demo","config":{"repo":"team/bot"}});
    git(&f.base, &["config", "branch.main.remote", "missing"]).await?;
    let drifted = fs::read(f.config())?;
    assert!(turns.prepare(f.temp.path(), &attempt).await.is_err());
    assert_eq!(fs::read(f.config())?, drifted);

    attempt["config"]["repair_checkout"] = json!(true);
    let checkout = turns.prepare(f.temp.path(), &attempt).await?.unwrap();
    assert_eq!(checkout.directory, f.base);
    assert_eq!(fs::read(f.config())?, sealed);
    assert_eq!(fs::read(&f.backups()?[0])?, drifted);
    drop(checkout);

    git(&f.base, &["config", "owner.edit", "keep"]).await?;
    let edited = fs::read(f.config())?;
    let refusal = turns.prepare(f.temp.path(), &attempt).await.err().unwrap();
    assert!(refusal.to_string().contains("outside the seal"));
    assert_eq!(fs::read(f.config())?, edited);
    assert_eq!(f.backups()?.len(), 1);
    Ok(())
}
