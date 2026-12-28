//! States between two private steps, which the public API cannot pause at.
use super::*;
use crate::jobs::repositories::folder;

struct Fixture {
    _temp: tempfile::TempDir,
    repo: Repository,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let repo = Repository::new(&temp.path().canonicalize()?, "acme/web")?;
        repo.seed(&json!({"files":{"note":"first"}})).await?;
        assert!(repo.update_mirror().await?.is_none());
        Ok(Self { _temp: temp, repo })
    }

    /// Lose the loose ref directory after the last successful refresh.
    async fn damage(&self) -> Result<()> {
        git(&self.repo.mirror, &["pack-refs", "--all"]).await?;
        fs::remove_dir_all(self.repo.mirror.join("refs"))?;
        Ok(())
    }

    fn beside(path: &Path) -> Result<usize> {
        Ok(fs::read_dir(path.parent().unwrap())?.count())
    }
}

#[tokio::test]
async fn a_failed_base_clone_rebuilds_the_mirror_once() -> Result<()> {
    let f = Fixture::new().await?;
    let repo = &f.repo;
    f.damage().await?;
    let kept = repo.fill_base().await?.context("expected a rebuild")?;
    assert!(kept.starts_with(&format!("{}.broken-", folder("acme/web")?)));
    assert!(repo.mirror.with_file_name(&kept).is_dir());
    assert_eq!(fs::read_to_string(repo.base.join("note"))?, "first");
    repo.verify()?;
    assert_eq!(Fixture::beside(&repo.base)?, 1);

    // The first copy still needs review, so a second loss is not rebuilt.
    fs::remove_dir_all(&repo.base)?;
    f.damage().await?;
    let error = repo.fill_base().await.unwrap_err();
    assert!(error.is::<Attention>());
    assert!(error.to_string().contains("previous broken mirror"));
    assert!(!repo.base.exists());
    assert_eq!(Fixture::beside(&repo.base)?, 0);
    assert_eq!(Fixture::beside(&repo.mirror)?, 2);
    Ok(())
}

#[tokio::test]
async fn a_failed_base_fetch_rebuilds_the_mirror_and_keeps_local_edits() -> Result<()> {
    let f = Fixture::new().await?;
    let repo = &f.repo;
    assert!(repo.fill_base().await?.is_none());
    fs::write(repo.base.join("note"), "draft")?;
    let head = git(&repo.base, &["rev-parse", "HEAD"]).await?;
    repo.seed(&json!({"files":{"note":"second"}})).await?;
    assert!(repo.update_mirror().await?.is_none());
    f.damage().await?;
    assert!(repo.fill_base().await?.is_some());
    let fetched = git(&repo.base, &["rev-parse", "refs/remotes/origin/main"]).await?;
    assert_eq!(fetched, git(&repo.source, &["rev-parse", "HEAD"]).await?);
    assert_eq!(git(&repo.base, &["rev-parse", "HEAD"]).await?, head);
    assert_eq!(fs::read_to_string(repo.base.join("note"))?, "draft");
    Ok(())
}

#[tokio::test]
async fn a_base_fetch_blocked_by_its_own_lock_does_not_blame_the_mirror() -> Result<()> {
    let f = Fixture::new().await?;
    let repo = &f.repo;
    repo.fill_base().await?;
    repo.seed(&json!({"files":{"note":"second"}})).await?;
    repo.update_mirror().await?;
    let lock = repo.base.join(".git/refs/remotes/origin/main.lock");
    fs::create_dir_all(lock.parent().unwrap())?;
    fs::write(&lock, "still owned")?;
    let error = repo.fill_base().await.unwrap_err();
    assert!(!error.is::<Attention>(), "{error}");
    assert_eq!(fs::read_to_string(lock)?, "still owned");
    assert_eq!(Fixture::beside(&repo.mirror)?, 1);
    Ok(())
}

#[tokio::test]
async fn an_empty_directory_reserved_during_the_clone_is_not_replaced() -> Result<()> {
    let f = Fixture::new().await?;
    let repo = &f.repo;
    let stage = clone_stage(&repo.base, &repo.mirror, false).await?;
    fs::create_dir(&repo.base)?;
    assert!(repo.install(stage, &repo.base).is_err());
    assert!(repo.base.read_dir()?.next().is_none());
    assert!(!repo.metadata.join("base").exists());
    Ok(())
}

#[tokio::test]
async fn a_checkout_created_during_the_base_clone_is_not_replaced() -> Result<()> {
    let f = Fixture::new().await?;
    let repo = &f.repo;
    let stage = clone_stage(&repo.base, &repo.mirror, false).await?;
    fs::create_dir(&repo.base)?;
    let draft = repo.base.join("draft");
    fs::write(&draft, "someone else")?;
    assert!(repo.install(stage, &repo.base).is_err());
    assert_eq!(fs::read_to_string(draft)?, "someone else");
    assert_eq!(Fixture::beside(&repo.base)?, 1);
    assert!(!repo.metadata.join("base").exists());
    Ok(())
}

#[tokio::test]
async fn a_worktree_registered_just_before_the_move_puts_the_mirror_back() -> Result<()> {
    let f = Fixture::new().await?;
    let repo = &f.repo;
    f.damage().await?;
    let evidence = Evidence {
        refs: packed_refs(&repo.mirror)?,
        config: fs::read(repo.mirror.join("config"))?,
    };
    repo.unchanged(&repo.mirror, &evidence)?;
    let stage = clone_stage(&repo.mirror, &repo.source, true).await?;
    let link = repo.mirror.join("worktrees/late");
    fs::create_dir_all(&link)?;
    fs::write(link.join("gitdir"), "synthetic registration")?;
    let error = repo.relocate(stage, &evidence).unwrap_err();
    assert!(error.is::<Attention>());
    assert!(error.to_string().contains("registered worktrees"));
    assert!(link.join("gitdir").is_file());
    assert_eq!(packed_refs(&repo.mirror)?, evidence.refs);
    assert_eq!(Fixture::beside(&repo.mirror)?, 1);
    Ok(())
}
