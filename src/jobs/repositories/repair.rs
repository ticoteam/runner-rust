//! Recover a missing bot instruction file under the fixture's repository lock.
//! A second clone can become the base only if it passes the existing seal.
//! Explicit repair first restores managed settings that drifted from it.
use super::{CatchUp, Repository, git, inside, other_operation, revision, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

mod config;
use config::{ConfigLock, check_locks};

const LIMIT: u64 = 1024 * 1024;

fn instructions(dir: &Path) -> Result<bool> {
    for name in ["AGENTS.md", "AGENT.md"] {
        let path = inside(dir, name)?;
        if path.try_exists()? {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file() && meta.len() <= LIMIT,
                "invalid instructions"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(meta.nlink() == 1, "linked instructions");
            }
            return Ok(true);
        }
    }
    Ok(false)
}

// Check the fetched tree before touching HEAD, including the case where the
// incoming revision changes other files but still lacks instructions.
async fn check_tip(repo: &Path, tip: &str) -> Result<()> {
    for name in ["AGENTS.md", "AGENT.md"] {
        let entry = git(repo, &["ls-tree", "-l", tip, "--", name]).await?;
        if entry.is_empty() {
            continue;
        }
        let mut fields = entry.split_whitespace();
        ensure!(
            matches!(fields.next(), Some("100644" | "100755"))
                && fields.next() == Some("blob")
                && fields
                    .nth(1)
                    .and_then(|n| n.parse::<u64>().ok())
                    .is_some_and(|n| n <= LIMIT)
                && fields.next() == Some(name),
            "invalid source instructions"
        );
        return Ok(());
    }
    bail!("the source has no AGENTS.md either")
}

// A relative gitdir points from the registration, independent of the runner's
// working directory. Resolve it lexically so a vanished tree is still legible.
fn registered_dir(workspace: &Path, admin: &Path) -> Result<PathBuf> {
    let file = inside(admin, "gitdir")?;
    let meta = file.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= 4096, "invalid registration");
    let data = fs::read_to_string(file)?;
    let path = admin.join(data.trim_end_matches(['\r', '\n']));
    ensure!(path.file_name().is_some_and(|s| s == ".git"), "bad gitdir");
    let mut normalized = PathBuf::new();
    for component in path.parent().context("bad gitdir")?.components() {
        match component {
            Component::ParentDir => ensure!(normalized.pop(), "bad gitdir"),
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    let relative = normalized
        .strip_prefix(workspace)
        .context("external worktree")?;
    inside(workspace, text(relative)?)
}

fn check_links(repo: &Repository) -> Result<()> {
    let entries = inside(&repo.base.join(".git"), "worktrees")?;
    if !entries.try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(entries)? {
        let entry = entry?;
        ensure!(entry.file_type()?.is_dir(), "invalid worktree metadata");
        let path = registered_dir(&repo.workspace, &entry.path())?;
        if path.try_exists()? {
            let relative = path.strip_prefix(&repo.workspace)?;
            bail!(
                "live task worktrees still use this checkout ({})",
                text(relative)?
            );
        }
    }
    Ok(())
}

impl Repository {
    pub(in crate::jobs) async fn repair(&self, root: &Path, replace: bool) -> Result<Value> {
        let exists = self.base.try_exists()?;
        let mut restored = None;
        if exists {
            if replace {
                restored = self.restore_config().await?;
            }
            self.verify_base()?;
        }
        // Name the copy of a replaced configuration in every later answer.
        let answer = |mut row: Value, preserved: Option<String>| {
            if let Some(name) = preserved {
                row["preserved_mirror"] = json!(name);
            }
            if let Some(name) = &restored {
                row["config_backup"] = json!(name);
            }
            row
        };
        if exists && instructions(&self.base)? {
            return Ok(answer(json!({"state":"present"}), None));
        }
        self.verify_source()?;
        let preserved = self.update_mirror().await?;
        let tip = git(&self.mirror, &["rev-parse", "refs/heads/main"]).await?;
        check_tip(&self.mirror, revision(&tip)?).await?;
        if !exists {
            let preserved = preserved.or(self.fill_base().await?);
            ensure!(instructions(&self.base)?, "clone lacks instructions");
            return Ok(answer(json!({"state":"cloned"}), preserved));
        }

        let admin = self.base.join(".git");
        ensure!(
            !other_operation(&admin)? && !inside(&admin, "MERGE_HEAD")?.try_exists()?,
            "a Git operation is in progress"
        );
        let head = git(&self.base, &["rev-parse", "HEAD"]).await?;
        let preserved = preserved.or(self.fill_base().await?);
        let reason = if !self.on_main().await? {
            "no managed upstream"
        } else if !self.ancestor(&head, &tip).await? {
            "local commits are absent from the source"
        } else {
            match self.fast_forward(&tip).await? {
                CatchUp::Current if instructions(&self.base)? => {
                    return Ok(answer(json!({"state":"fast_forwarded"}), preserved));
                }
                CatchUp::Current => "instructions are still missing",
                CatchUp::Kept(reason) => reason,
                CatchUp::Retry => bail!("could not fetch instructions"),
            }
        };
        ensure!(replace, "{reason}");
        check_locks(&admin)?;
        check_links(self)?;
        let parked = git(
            &self.base,
            &["for-each-ref", "--count=1", "refs/tico/session-wip/"],
        )
        .await?;
        ensure!(
            parked.is_empty(),
            "parked task work still uses this checkout"
        );

        let parent = self.base.parent().context("missing base parent")?;
        let prefix = format!("{}.set-aside-", text(self.base.strip_prefix(parent)?)?);
        let stage = tempfile::Builder::new()
            .prefix(&prefix)
            .tempdir_in(parent)?;
        git(
            stage.path(),
            &[
                "clone",
                "--no-local",
                "--template=",
                text(&self.mirror)?,
                ".",
            ],
        )
        .await?;
        self.check_config(stage.path(), false)?;
        ensure!(
            instructions(stage.path())? && git(stage.path(), &["rev-parse", "HEAD"]).await? == tip,
            "replacement checkout did not match the source"
        );
        // Git writers now fail until the exchange. An edit that finished
        // earlier no longer matches the seal and stops the replacement.
        let mut held = ConfigLock::acquire(&admin)?;
        self.verify()?;
        ensure!(
            git(&self.base, &["rev-parse", "HEAD"]).await? == head
                && !instructions(&self.base)?
                && !other_operation(&admin)?
                && !inside(&admin, "MERGE_HEAD")?.try_exists()?,
            "checkout changed during repair"
        );
        ensure!(
            !crate::integrations::Integrations::pending_under(
                root.parent().context("missing fixture root")?,
                &self.base
            ),
            "pending file publication"
        );
        check_links(self)?;
        super::Move::Exchange.apply(&self.base, stage.path())?;
        // The temporary name now belongs to the original checkout, and our
        // configuration lock moved with it.
        let kept = stage.keep();
        held.moved(&kept.join(".git"));
        drop(held);
        let kept = text(kept.strip_prefix(parent)?)?;
        Ok(answer(
            json!({"state":"replaced", "reason":reason, "kept":kept}),
            preserved,
        ))
    }
}
