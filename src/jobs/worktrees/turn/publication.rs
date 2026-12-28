//! Initial publication and permission to remove a checkout are separate.
//! A tracking branch can have local commits, and several branches can point
//! to the same commit. Release still needs the sealed source's history.
use super::{Managed, Repository};
use crate::jobs::process::git_status;
use anyhow::{Result, bail, ensure};

#[derive(Debug, PartialEq, Eq)]
enum History {
    Current,
    Local,
    Detached,
    Unborn,
}

async fn inspect(repo: &Repository) -> Result<History> {
    repo.verify_base()?;
    if repo.resolve("HEAD^{commit}").await?.is_none() {
        return Ok(History::Unborn);
    }
    let (status, upstream) = git_status(
        &repo.base,
        &[
            "rev-parse",
            "--verify",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )
    .await?;
    if status.success() {
        // Only the sealed main branch has an upstream in these clones.
        ensure!(
            upstream == "refs/remotes/origin/main",
            "unexpected checkout upstream"
        );
        return Ok(History::Current);
    }
    let (status, _) = git_status(&repo.base, &["symbolic-ref", "-q", "HEAD"]).await?;
    match status.code() {
        Some(0) => Ok(History::Local),
        Some(1) => Ok(History::Detached),
        _ => bail!("cannot inspect checkout branch"),
    }
}

/// There is no automatic first push to an external repository. Keep
/// untracked and detached work local, including instruction and memory edits.
pub(super) async fn select(
    repo: Repository,
    warning: Option<String>,
) -> Result<(Managed, Option<String>)> {
    let note = match inspect(&repo).await? {
        History::Current => return Ok((Managed::Base(repo), warning)),
        History::Local => "The branch has no upstream. Its history stays local.",
        History::Detached => "Skipped publication because HEAD is detached.",
        History::Unborn => bail!("skipped publication because the checkout has no commit"),
    };
    let note = warning.map_or_else(|| note.to_owned(), |prior| format!("{prior} {note}"));
    Ok((Managed::Local(repo), Some(note)))
}
