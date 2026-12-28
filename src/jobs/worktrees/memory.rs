//! Commit only the two documented memory folders in a sealed fixture.
use super::{Repository, Tree, git, inside, other_operation, revision};
use crate::jobs::{
    process::{git_status, git_with_index},
    repositories::text,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::BTreeSet, fs::File, io, path::Path};
use tempfile::TempPath;

mod lane;
mod pass;
mod publication;
pub(super) use pass::Pass;
#[cfg(test)]
mod tests;

fn available(admin: &Path) -> Result<()> {
    ensure!(
        !other_operation(admin)?
            && !inside(admin, "locked")?.try_exists()?
            && !inside(admin, "MERGE_HEAD")?.try_exists()?,
        "checkout is busy"
    );
    Ok(())
}

// Use Git's own lock name to exclude concurrent index writers. Git uses
// a separate lock for updates to the copy named by GIT_INDEX_FILE.
fn copy_index(admin: &Path, index: &Path) -> Result<TempPath> {
    let pending = inside(admin, "index.lock")?;
    let mut output = File::create_new(&pending)?;
    let pending = TempPath::try_from_path(pending)?;
    let mut input = File::open(index)?;
    let metadata = input.metadata()?;
    ensure!(metadata.len() <= 20_000_000, "index too large");
    io::copy(&mut input, &mut output)?;
    // Git uses the index timestamp to spot same-tick working tree edits.
    output.set_modified(metadata.modified()?)?;
    Ok(pending)
}

pub(super) async fn commit(dir: &Path, admin: &Path, run_id: &str) -> Result<bool> {
    crate::hub::segment(run_id)?;
    available(admin)?;
    let index = inside(admin, "index")?;
    let pending = copy_index(admin, &index)?;
    let status = git_with_index(
        dir,
        &[
            "status",
            "--porcelain=v1",
            "--no-renames",
            "--untracked-files=all",
            "-z",
            "--",
            "memory/",
            "knowledge/",
        ],
        Some(&pending),
    )
    .await?;
    if status.is_empty() {
        return Ok(false);
    }

    let mut paths = BTreeSet::new();
    let mut new = Vec::new();
    for record in status.split_terminator('\0') {
        let name = record.get(3..).context("missing memory path")?;
        ensure!(
            name.starts_with("memory/") || name.starts_with("knowledge/"),
            "unexpected memory path"
        );
        // An ignored replacement for a staged deletion has no second
        // status record. A path-limited commit would read it from disk.
        if record.starts_with("D  ") {
            ensure!(
                !inside(dir, name)?.try_exists()?,
                "staged memory deletion has a replacement"
            );
        }
        let simple = matches!(
            &record[..3],
            "?? " | " A " | " M " | " D " | "A  " | "M  " | "D  "
        );
        ensure!(
            simple && paths.insert(name.to_owned()),
            "memory has conflicting or partially staged changes"
        );
        if record.starts_with("?? ") {
            new.push(name);
        }
    }
    Tree::validate_files(dir, &paths)?;

    // commit --only starts from HEAD for every path outside this list.
    // Declare new paths without first staging any of their contents.
    if !new.is_empty() {
        let mut args = vec!["--literal-pathspecs", "add", "--intent-to-add", "--"];
        args.extend(new);
        git_with_index(dir, &args, Some(&pending)).await?;
    }
    let message = format!("Memory from run {run_id}\n\nTico-Run: {run_id}");
    let mut args = vec![
        "--literal-pathspecs",
        "commit",
        "--only",
        "-m",
        &message,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    git_with_index(dir, &args, Some(&pending)).await?;
    pending.persist(index).map_err(|error| error.error)?;
    Ok(true)
}

impl Tree {
    pub(super) async fn finish(&self, operation: &str, input: &Value) -> Result<()> {
        ensure!(
            self.known && self.marker.checkout_state == "ready",
            "checkout not ready"
        );
        self.verify().await?;
        let admin = self.registration()?;
        available(&admin)?;
        if operation == "finish" && input["commit_memory"] != false {
            let run_id = input["run_id"].as_str().context("missing run id")?;
            commit(&self.dir, &admin, run_id).await?;
        }
        self.catch_up().await
    }

    async fn catch_up(&self) -> Result<()> {
        let head = self.verify().await?;
        let incoming = self
            .source_head("refs/heads/main")
            .await?
            .context("no fixture main branch")?;
        if self.repo.ancestor(&incoming, &head).await? {
            return Ok(());
        }
        let target = prepare_update(&self.repo, &self.dir, &head, incoming).await?;
        ensure!(self.verify().await? == head, "task branch changed");
        available(&self.registration()?)?;
        apply_update(&self.dir, &target).await
    }
}

async fn prepare_update(
    repo: &Repository,
    dir: &Path,
    head: &str,
    incoming: String,
) -> Result<String> {
    let staged = git(dir, &["diff", "--cached", "--name-only", "--no-renames"]).await?;
    ensure!(staged.is_empty(), "staged changes block catch-up: {staged}");

    // Resolve divergence in the object store. A conflict never installs
    // markers or an unmerged index in the active checkout.
    let target = if repo.ancestor(head, &incoming).await? {
        incoming
    } else {
        let rules = MergeRules::new(repo)?;
        let (status, output) = git_status(
            dir,
            &[
                "-c",
                &rules.option,
                "merge-tree",
                "--write-tree",
                "--name-only",
                "-z",
                head,
                &incoming,
            ],
        )
        .await?;
        let mut fields = output.split('\0');
        let tree = fields.next().context("missing merge tree")?;
        if status.code() == Some(1) {
            let paths = fields.take_while(|v| !v.is_empty()).collect::<Vec<_>>();
            anyhow::bail!(
                "source changes conflict with unpushed commits in {}",
                paths.join(", ")
            );
        }
        ensure!(status.success(), "memory merge failed");
        git(
            dir,
            &[
                "commit-tree",
                revision(tree)?,
                "-p",
                head,
                "-p",
                &incoming,
                "-m",
                "Merge synthetic source changes",
            ],
        )
        .await?
    };
    check_collisions(dir, head, &target).await?;
    Ok(target)
}

// A command-scoped attributes file leaves a bot's Git settings untouched.
struct MergeRules {
    _file: tempfile::NamedTempFile,
    option: String,
}

impl MergeRules {
    fn new(repo: &Repository) -> Result<Self> {
        let file = tempfile::NamedTempFile::new_in(&repo.workspace)?;
        std::fs::write(
            file.path(),
            "memory/**/*.md merge=union\nmemory/state.md merge=text\n",
        )?;
        Ok(Self {
            option: format!("core.attributesFile={}", text(file.path())?),
            _file: file,
        })
    }
}

async fn check_collisions(dir: &Path, head: &str, target: &str) -> Result<()> {
    // Include ignored files in this check. A new tracked directory can
    // collide with an untracked file at any component of its name.
    let local = git(dir, &["ls-files", "--others", "-z"]).await?;
    let local: BTreeSet<_> = local.split_terminator('\0').map(str::to_owned).collect();
    let changed = git(
        dir,
        &["diff", "--name-only", "--no-renames", "-z", head, target],
    )
    .await?;
    for name in changed.split_terminator('\0') {
        let prefix = format!("{name}/");
        let below = local
            .range(prefix.clone()..)
            .next()
            .is_some_and(|path| path.starts_with(&prefix));
        let above = Path::new(name)
            .ancestors()
            .filter_map(Path::to_str)
            .any(|path| local.contains(path));
        ensure!(!above && !below, "local file blocks catch-up: {name}");
    }
    Ok(())
}

async fn apply_update(dir: &Path, target: &str) -> Result<()> {
    git(
        dir,
        &[
            "merge",
            "--ff-only",
            "--no-overwrite-ignore",
            revision(target)?,
        ],
    )
    .await?;
    Ok(())
}
