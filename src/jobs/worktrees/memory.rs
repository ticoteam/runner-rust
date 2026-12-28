//! Commit only the two documented memory folders in a sealed fixture.
use super::{Tree, git, inside, other_operation, revision};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

fn available(admin: &Path) -> Result<()> {
    ensure!(
        !other_operation(admin)?
            && !inside(admin, "locked")?.try_exists()?
            && !inside(admin, "MERGE_HEAD")?.try_exists()?,
        "checkout is busy"
    );
    Ok(())
}

pub(super) async fn commit(dir: &Path, admin: &Path, run_id: &str) -> Result<bool> {
    crate::hub::segment(run_id)?;
    available(admin)?;
    let status = git(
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
        // Never replace a staged version with a second edit. A staged
        // deletion followed by a new draft produces two separate records.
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
        git(dir, &args).await?;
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
    git(dir, &args).await?;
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
        let staged = git(
            &self.dir,
            &["diff", "--cached", "--name-only", "--no-renames"],
        )
        .await?;
        ensure!(staged.is_empty(), "staged changes block catch-up: {staged}");

        // Resolve divergence in the object store. A conflict never installs
        // markers or an unmerged index in the active task checkout.
        let target = if self.repo.ancestor(&head, &incoming).await? {
            incoming
        } else {
            let tree = git(&self.dir, &["merge-tree", "--write-tree", &head, &incoming]).await?;
            git(
                &self.dir,
                &[
                    "commit-tree",
                    revision(&tree)?,
                    "-p",
                    &head,
                    "-p",
                    &incoming,
                    "-m",
                    "Merge synthetic source changes",
                ],
            )
            .await?
        };
        // Include ignored files in this check. A new tracked directory can
        // collide with an untracked file at any component of its name.
        let local = self.paths(&["ls-files", "--others", "-z"]).await?;
        let changed = self
            .paths(&["diff", "--name-only", "--no-renames", "-z", &head, &target])
            .await?;
        for name in changed {
            let prefix = format!("{name}/");
            let below = local
                .range(prefix.clone()..)
                .next()
                .is_some_and(|path| path.starts_with(&prefix));
            let above = Path::new(&name)
                .ancestors()
                .filter_map(Path::to_str)
                .any(|path| local.contains(path));
            ensure!(!above && !below, "local file blocks catch-up");
        }
        ensure!(self.verify().await? == head, "task branch changed");
        available(&self.registration()?)?;
        git(
            &self.dir,
            &[
                "merge",
                "--ff-only",
                "--no-overwrite-ignore",
                revision(&target)?,
            ],
        )
        .await?;
        Ok(())
    }
}
