//! Another checkout can rebase the branch this one is on. HEAD then names the
//! new commit while the index and files still hold the old one, which reads
//! as staged changes that undo the move. Follow only when this checkout is
//! provably an untouched copy of a commit the branch used to name.
use super::{Repository, git, git_status, inside, other_operation};
use crate::jobs::repositories::revision;
use anyhow::{Context, Result, bail, ensure};
use std::{io, path::Path};

#[cfg(test)]
mod tests;

impl Repository {
    /// Bring a linked checkout up to its moved branch. False means nothing
    /// was changed. The caller holds the checkout's locks.
    pub(in crate::jobs) async fn follow_moved_branch(
        &self,
        dir: &Path,
        admin: &Path,
        branch: &str,
    ) -> Result<bool> {
        self.verify_base()?;
        follow(dir, admin, branch, |_| Ok(())).await
    }
}

async fn follow(
    dir: &Path,
    admin: &Path,
    branch: &str,
    before_switch: impl FnOnce(&Path) -> Result<()>,
) -> Result<bool> {
    // A state that cannot be inspected is not proof. Leave it alone.
    let Ok(Some((from, to))) = movement(dir, admin, branch).await else {
        return Ok(false);
    };
    before_switch(dir)?;
    if git(dir, &["rev-parse", "HEAD"]).await? != to {
        return Ok(false);
    }
    // Git checks each path it would replace against the index once more, and
    // refuses the whole switch before writing if one was edited meanwhile.
    let (switched, _) = git_status(dir, &["read-tree", "-m", "-u", &from, &to]).await?;
    if !switched.success() {
        return Ok(false);
    }
    // Log the arrival in this checkout's HEAD. Without it, a later staged
    // return to the old commit would look like the same move and be undone.
    git(
        dir,
        &[
            "update-ref",
            "-m",
            "follow branch moved in another checkout",
            "HEAD",
            &to,
            &to,
        ],
    )
    .await
    .context("the branch moved again while its files were updated")?;
    Ok(true)
}

/// The commit these files belong to and the one HEAD names now.
async fn movement(dir: &Path, admin: &Path, branch: &str) -> Result<Option<(String, String)>> {
    let reference = format!("refs/heads/{branch}");
    if git(dir, &["symbolic-ref", "-q", "HEAD"]).await? != reference {
        return Ok(None);
    }
    let to = git(dir, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
    revision(&to)?;
    // Only commands run in this checkout write its own HEAD log.
    let from = git(dir, &["log", "-g", "-n", "1", "--format=%H", "HEAD", "--"]).await?;
    revision(&from)?;
    if from == to || other_operation(admin)? || inside(admin, "MERGE_HEAD")?.try_exists()? {
        return Ok(None);
    }
    let held = git(dir, &["log", "-g", "--format=%H", &reference, "--"]).await?;
    if !held.lines().any(|commit| commit == from)
        || !same(dir, &["diff", "--cached", "--quiet", &from, "--"]).await?
    {
        return Ok(None);
    }
    // Files that were only touched need fresh timestamps in the index before
    // Git will replace them. The exit code only repeats the next check.
    git_status(dir, &["update-index", "-q", "--refresh"]).await?;
    if !same(dir, &["diff", "--quiet", "--"]).await? || !replaceable(dir, &from, &to).await? {
        return Ok(None);
    }
    Ok(Some((from, to)))
}

async fn same(dir: &Path, args: &[&str]) -> Result<bool> {
    match git_status(dir, args).await?.0.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("cannot compare the checkout"),
    }
}

/// Whether every path the switch writes or deletes still has its committed
/// contents. Index flags can hide an edit from diff, and recent Git versions
/// let read-tree overwrite an ignored file, so look at the disk.
async fn replaceable(dir: &Path, from: &str, to: &str) -> Result<bool> {
    let changes = git(dir, &["diff-tree", "-r", "-z", "--no-renames", from, to]).await?;
    let mut fields = changes.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(meta) = fields.next() {
        let name = fields.next().context("missing changed path")?;
        let mut parts = meta.trim_start_matches(':').split(' ');
        let (Some(old), Some(new), Some(oid)) = (parts.next(), parts.next(), parts.next()) else {
            bail!("invalid tree change");
        };
        revision(oid)?;
        let unchanged = match old {
            _ if new == "160000" => false,
            "000000" => vacant(dir, name)?,
            "100644" | "100755" => {
                files.push((name, oid));
                inside(dir, name)?.is_file()
            }
            "120000" => {
                let target = git(dir, &["cat-file", "blob", oid]).await?;
                dir.join(name).read_link()?.to_str() == Some(target.as_str())
            }
            _ => false,
        };
        if !unchanged {
            return Ok(false);
        }
    }
    for batch in files.chunks(64) {
        let mut args = vec!["hash-object", "--"];
        args.extend(batch.iter().map(|&(name, _)| name));
        let actual = git(dir, &args).await?;
        if !actual.lines().eq(batch.iter().map(|&(_, oid)| oid)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a new tracked file has nothing in its place, at any component.
fn vacant(dir: &Path, name: &str) -> Result<bool> {
    ensure!(!name.is_empty(), "empty changed path");
    let mut path = dir.to_owned();
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        match path.symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error.into()),
            Ok(meta) if meta.is_dir() && parts.peek().is_some() => {}
            Ok(_) => return Ok(false),
        }
    }
    Ok(false)
}
