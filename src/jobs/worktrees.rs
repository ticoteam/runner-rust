use super::{
    Jobs, digest,
    process::{git, git_status, setup},
    repositories::{Repository, other_operation, put_files, revision, text},
    storage::{directory, inside, key, lock, read, save},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

mod backlog;
mod backup;
mod catalog;
mod kept;
#[cfg(test)]
mod late;
mod lifecycle;
mod memory;
mod merge_tree;
mod pushes;
mod report;
mod restore;
mod retired;
mod session;
pub(crate) use session::departed::SessionSweep;
mod turn;
pub(crate) use turn::{Checkout, Checkouts};

pub fn safe_path(workspace: &Path, relative: &str) -> Result<PathBuf> {
    let first = relative.split('/').next().unwrap_or("");
    ensure!(
        !first.eq_ignore_ascii_case("repos")
            && !first.starts_with('.')
            && !relative.split('/').any(kept::reserved),
        "reserved workspace path"
    );
    let result = inside(workspace, relative)?;
    ensure!(
        text(result.strip_prefix(workspace)?)? == relative,
        "noncanonical worktree path"
    );
    Ok(result)
}

#[derive(Serialize, Deserialize)]
struct Marker {
    schema: u8,
    link_id: String,
    task_id: String,
    branch: String,
    path: String,
    repo: String,
    expected_base: String,
    expected_head: String,
    checkout_target: String,
    checkout_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_bot: Option<String>,
    backup_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    starting_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_skipped: Option<String>,
    /// Last tip before a removal wrote any local preservation commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kept_folders: Vec<String>,
    #[serde(default)]
    report: report::Observation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parking: Option<session::Parking>,
}

/// A supervisor-verified move. A finished task can still need a WIP
/// copy after its bot moves, but its topic must stay untouched.
#[derive(Clone, Copy)]
pub(crate) struct Relocation<'a> {
    pub destination: &'a str,
    pub publish_topic: bool,
}

struct Tree {
    repo: Repository,
    dir: PathBuf,
    file: PathBuf,
    marker: Marker,
    known: bool,
    recovery: Option<retired::Request>,
}

pub(crate) fn generated(path: &str) -> bool {
    let mut parent = "";
    for part in path.split('/') {
        if matches!(
            part,
            "node_modules"
                | ".venv"
                | "venv"
                | "dist"
                | "build"
                | "target"
                | ".next"
                | "__pycache__"
                | ".cache"
                | "coverage"
                | ".pytest_cache"
                | ".mypy_cache"
                | ".ruff_cache"
                | ".tox"
                | ".gradle"
                | ".turbo"
                | ".parcel-cache"
                | ".DS_Store"
                | ".idea"
                | ".vscode"
                | "out"
                | ".build"
                | ".swiftpm"
                | "DerivedData"
                | "ruff-baseline.toml"
                | "api.d.ts"
                | ".basedpyright"
                | "ci-results"
        ) || part.ends_with(".egg-info")
            || part.ends_with(".pyc")
            || matches!(
                (parent, part),
                ("gen", "schemas") | (".terraform", "providers" | "plugin-cache")
            )
        {
            return true;
        }
        parent = part;
    }
    false
}

fn plain_folder(root: &Path) -> Result<()> {
    let mut folders = vec![root.to_owned()];
    let mut remaining = 10_000;
    while let Some(dir) = folders.pop() {
        for entry in fs::read_dir(&dir)? {
            ensure!(remaining > 0, "checkout too large to inspect");
            remaining -= 1;
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().context("non-text file name")?;
            if dir == root && name == ".git" && entry.file_type()?.is_file() {
                continue;
            }
            let child = inside(&dir, name)?;
            if child.is_dir() {
                folders.push(child);
            }
        }
    }
    Ok(())
}

fn without_incoming_label(line: &str) -> &str {
    if line.starts_with(">>>>>>> ") {
        ">>>>>>> "
    } else {
        line
    }
}

impl Tree {
    async fn load(root: &Path, repo: Repository, row: &Value) -> Result<Self> {
        Self::load_for(root, repo, row, None).await
    }

    async fn load_for(
        root: &Path,
        repo: Repository,
        row: &Value,
        recovery: Option<retired::Request>,
    ) -> Result<Self> {
        let task = key(row["task_id"].as_str().unwrap_or("task"))?;
        let link = key(row["link_id"]
            .as_str()
            .or_else(|| row["id"].as_str())
            .unwrap_or(task))?;
        let file = inside(&directory(root, "links")?, &format!("{link}.json"))?;
        let saved: Option<Marker> = read(&file)?;
        let known = saved.is_some();
        let base_identity = digest(text(&repo.base)?);
        let marker = saved.unwrap_or_else(|| Marker {
            schema: 1,
            link_id: link.into(),
            task_id: task.into(),
            repo: repo.name.clone(),
            branch: row["branch"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("task/{task}")),
            path: row["path"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("tasks/{task}")),
            expected_base: base_identity.clone(),
            expected_head: String::new(),
            checkout_target: String::new(),
            checkout_state: "queued".into(),
            session_bot: None,
            backup_head: None,
            starting_head: None,
            recovery_from: None,
            snapshot_skipped: None,
            before_snapshot: None,
            kept_folders: Vec::new(),
            report: report::Observation::default(),
            parking: None,
        });
        ensure!(
            marker.schema == 1
                && marker.repo == repo.name
                && marker.task_id == task
                && marker.link_id == link
                && marker.expected_base == base_identity,
            "registration identity mismatch"
        );
        for (name, expected) in [
            ("branch", &marker.branch),
            ("path", &marker.path),
            ("expected_base", &marker.expected_base),
            ("expected_head", &marker.expected_head),
            ("checkout_target", &marker.checkout_target),
        ] {
            if let Some(actual) = row[name].as_str().filter(|s| !s.is_empty()) {
                let replay = name == "branch"
                    && recovery
                        .as_ref()
                        .is_some_and(|request| request.replays(&marker, actual));
                ensure!(
                    !known || actual == expected || replay,
                    "registration field mismatch"
                );
            }
        }
        Self::validate_branch(&repo, &marker.branch).await?;
        let dir = safe_path(&repo.workspace, &marker.path)?;
        Ok(Self {
            repo,
            dir,
            marker,
            file,
            known,
            recovery,
        })
    }

    async fn validate_branch(repo: &Repository, branch: &str) -> Result<()> {
        ensure!(
            !branch.starts_with('-')
                && !branch.starts_with('@')
                && branch.len() <= 200
                && branch != "main"
                && !branch.starts_with("wip/"),
            "invalid task branch"
        );
        git(
            &repo.base,
            &["check-ref-format", &format!("refs/heads/{branch}")],
        )
        .await?;
        Ok(())
    }

    fn transition(&mut self, phase: &str) -> Result<()> {
        if self.marker.checkout_state != phase {
            self.marker.report.clear_checkout();
        }
        self.marker.checkout_state = phase.to_owned();
        save(&self.file, &self.marker)?;
        self.known = true;
        Ok(())
    }

    fn registration(&self) -> Result<PathBuf> {
        ensure!(
            self.dir.symlink_metadata()?.is_dir(),
            "invalid worktree root"
        );
        let dot = self.dir.join(".git");
        let info = dot.symlink_metadata()?;
        ensure!(
            info.is_file() && info.len() < 4096,
            "expected linked Git worktree"
        );
        let body = fs::read_to_string(&dot)?;
        let path = Path::new(
            body.trim()
                .strip_prefix("gitdir: ")
                .context("invalid Git directory")?,
        );
        let common = self.repo.base.join(".git");
        let registrations = inside(&common, "worktrees")?;
        ensure!(
            path.parent() == Some(&registrations) && path.canonicalize()? == path,
            "wrong worktree registration"
        );
        let reverse = inside(path, "gitdir")?;
        ensure!(
            Path::new(fs::read_to_string(reverse)?.trim()) == dot,
            "registration points elsewhere"
        );
        ensure!(
            fs::read_to_string(inside(path, "commondir")?)?.trim() == "../..",
            "wrong common directory"
        );
        Ok(path.to_owned())
    }

    async fn follow_branch(&self) -> Result<()> {
        if self.known
            && self.marker.checkout_state == "ready"
            && let Ok(admin) = self.registration()
        {
            self.repo
                .follow_moved_branch(&self.dir, &admin, &self.marker.branch)
                .await?;
        }
        Ok(())
    }

    async fn verify(&self) -> Result<String> {
        self.registration()?;
        let current = git(&self.dir, &["symbolic-ref", "HEAD"]).await?;
        ensure!(
            current == format!("refs/heads/{}", self.marker.branch),
            "branch changed"
        );
        let head = git(&self.dir, &["rev-parse", "HEAD"]).await?;
        revision(&head)?;
        Ok(head)
    }

    async fn status(&self) -> Result<String> {
        git(&self.dir, &["status", "--porcelain", "--ignored", "-z"]).await
    }

    async fn paths(&self, args: &[&str]) -> Result<BTreeSet<String>> {
        Ok(git(&self.dir, args)
            .await?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect())
    }

    async fn conflicts(&self) -> Result<BTreeSet<String>> {
        self.paths(&["diff", "--name-only", "--diff-filter=U", "-z"])
            .await
    }

    /// Reproduce the merge in Git's object store. Compare all index stages,
    /// then use Git's original AUTO_MERGE tree for the exact on-disk bytes
    /// (including marker labels, which depend on the original arguments).
    async fn clear_merge(&self, can_snapshot: bool) -> Result<()> {
        let registration = self.registration()?;
        ensure!(
            !other_operation(&registration)?,
            "another operation in progress"
        );
        if !inside(&registration, "MERGE_HEAD")?.try_exists()? {
            ensure!(self.conflicts().await?.is_empty(), "unmerged index");
            return Ok(());
        }
        let incoming = fs::read_to_string(inside(&registration, "MERGE_HEAD")?)?;
        let incoming = revision(incoming.trim())?;
        let (status, output) = git_status(
            &self.dir,
            &[
                "merge-tree",
                "--write-tree",
                "-z",
                "--no-messages",
                "HEAD",
                incoming,
            ],
        )
        .await?;
        self.abort_replay(can_snapshot, status.code(), &output)
            .await
    }

    async fn abort_replay(
        &self,
        can_snapshot: bool,
        code: Option<i32>,
        output: &str,
    ) -> Result<()> {
        let merge_tree::Replay::Conflicts {
            tree: result,
            records,
        } = merge_tree::parse(code, output)?
        else {
            bail!("cannot reproduce conflicts");
        };
        let stages = merge_tree::stages(records)?;
        let index = git(&self.dir, &["ls-files", "--unmerged", "-z"]).await?;
        ensure!(
            stages
                == merge_tree::stages(index.strip_suffix('\0').context("missing unmerged index")?)?,
            "merge has staged resolutions"
        );
        let conflicts = self.conflicts().await?;
        ensure!(
            stages
                .keys()
                .copied()
                .eq(conflicts.iter().map(String::as_str)),
            "inconsistent merge paths"
        );
        let original = git(&self.dir, &["rev-parse", "--verify", "AUTO_MERGE^{tree}"]).await?;
        let original = revision(&original)?;
        let diff = |a, b| ["diff", "--no-renames", "--name-only", "-z", a, b];
        for args in [diff(original, result), diff("--cached", original)] {
            ensure!(
                self.paths(&args).await?.is_subset(&conflicts),
                "merge contains edits"
            );
        }
        // Abort restores paths changed by the merge, including deletions.
        // A file recreated at a deleted path looks untracked to Git.
        let changed = self.paths(&diff("HEAD", result)).await?;
        // A recreated directory can hide the original path from ls-files,
        // as can a dangling symlink. Check the deletion itself before abort.
        for path in self
            .paths(&[
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                "--diff-filter=D",
                "HEAD",
                result,
            ])
            .await?
        {
            let file = inside(&self.dir, &path)?;
            match file.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(_) => bail!("deleted merge path was recreated"),
            }
        }
        let mut edits = self
            .paths(&["diff", "--no-renames", "--name-only", "-z"])
            .await?;
        edits.retain(|name| !conflicts.contains(name));
        edits.extend(self.paths(&["ls-files", "--others", "-z"]).await?);
        ensure!(
            changed.is_disjoint(&edits)
                && changed
                    .iter()
                    .chain(&conflicts)
                    .chain(&edits)
                    .all(|name| !name.contains('\u{fffd}')),
            "edited or ambiguous merge path"
        );
        if !edits.is_empty() {
            ensure!(can_snapshot, "kept dirty merge");
            Self::validate_files(&self.dir, &edits)?;
        }
        for path in conflicts {
            let file = inside(&self.dir, &path)?;
            ensure!(
                file.is_file() && file.metadata()?.len() <= 2_000_000,
                "invalid conflict"
            );
            let contents = fs::read_to_string(&file)?;
            ensure!(
                contents.lines().any(|line| line.starts_with("<<<<<<< "))
                    && contents.lines().any(|line| line.starts_with(">>>>>>> ")),
                "not a textual conflict"
            );
            let blobs = stages[path.as_str()];
            ensure!(
                blobs[1].is_some() && blobs[2].is_some(),
                "missing conflict side"
            );
            for oid in blobs.into_iter().flatten() {
                let blob = git(&self.dir, &["cat-file", "blob", oid]).await?;
                ensure!(!blob.contains(['\0', '\u{fffd}']), "ambiguous conflict");
            }
            // The replay labels the incoming side by object ID. The original
            // tree below additionally pins the exact labels and line endings.
            let replay = git(
                &self.dir,
                &["cat-file", "blob", &format!("{result}:{path}")],
            )
            .await?;
            ensure!(
                contents
                    .trim_end_matches('\n')
                    .split('\n')
                    .map(without_incoming_label)
                    .eq(replay.split('\n').map(without_incoming_label)),
                "conflict differs from replay"
            );
            git(
                &self.dir,
                &["rev-parse", "--verify", &format!("{original}:{path}")],
            )
            .await?;
        }
        self.verify_tracked_bytes(original, &edits).await?;
        git(&self.dir, &["merge", "--abort"]).await?;
        Ok(())
    }

    async fn inspect(&self) -> Result<Value> {
        let mut out = serde_json::to_value(&self.marker)?;
        let fields = out.as_object_mut().unwrap();
        fields.remove("report");
        fields.remove("parking");
        fields.remove("before_snapshot");
        fields.remove("session_bot");
        if fields.remove("recovery_from").is_some() {
            out["recovery_branch_missing"] = json!(true);
        }
        let phase = self.marker.checkout_state.as_str();
        out["setup_pending"] = json!(matches!(phase, "checkout_ready" | "setup_running"));
        if !self.dir.exists() {
            out["state"] = json!(match phase {
                "parked" => "parked",
                "removed" => "removed",
                "queued" | "initializing" => "pending",
                _ => "missing",
            });
            return Ok(out);
        }
        ensure!(self.known, "unregistered checkout");
        let head = self.verify().await?;
        let status = self.status().await?;
        let (ahead, behind) = self.distance().await?;
        out["state"] = json!(if phase == "ready" {
            "present"
        } else {
            "pending"
        });
        out["workspace_path"] = json!(self.marker.path);
        out["last_commit"] = json!(head);
        out["ahead"] = json!(ahead);
        out["behind"] = json!(behind);
        out["dirty"] = json!(!status.is_empty());
        out["dirty_files"] = json!(
            git(&self.dir, &["status", "--porcelain"])
                .await?
                .lines()
                .count()
        );
        out["merge_in_progress"] =
            json!(inside(&self.registration()?, "MERGE_HEAD")?.try_exists()?);
        out["unmerged_paths"] = json!(self.conflicts().await?.len());
        Ok(out)
    }

    fn wip_ref(&self) -> String {
        format!("refs/heads/wip/{}", self.marker.link_id)
    }

    async fn source_head(&self, reference: &str) -> Result<Option<String>> {
        let (status, head) = git_status(
            &self.repo.source,
            &["rev-parse", "--verify", "--quiet", reference],
        )
        .await?;
        ensure!(
            matches!(status.code(), Some(0 | 1)),
            "cannot inspect backup"
        );
        if status.success() {
            revision(&head)?;
            git(
                &self.repo.base,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-write-fetch-head",
                    text(&self.repo.source)?,
                    reference,
                ],
            )
            .await?;
            return Ok(Some(head));
        }
        Ok(None)
    }

    async fn target(&self) -> Result<String> {
        let branch = &self.marker.branch;
        let local = self.repo.resolve(&format!("refs/heads/{branch}")).await?;
        let candidates: Vec<_> = [
            local,
            self.source_head(&format!("refs/heads/{branch}")).await?,
            self.source_head(&self.wip_ref()).await?,
            self.marker.backup_head.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        for head in &candidates {
            revision(head)?;
        }
        // A later merge may contain both of two otherwise divergent tips.
        'candidate: for head in &candidates {
            for floor in &candidates {
                if floor != head && !self.repo.ancestor(floor, head).await? {
                    continue 'candidate;
                }
            }
            return Ok(head.clone());
        }
        ensure!(candidates.is_empty(), "separate saved histories");
        self.repo
            .resolve("refs/remotes/origin/main")
            .await?
            .context("missing default branch")
    }

    async fn add(&mut self, op: &str, input: &Value) -> Result<()> {
        self.materialize_checkout(op, input, false).await
    }

    async fn materialize_checkout(
        &mut self,
        op: &str,
        input: &Value,
        defer_setup: bool,
    ) -> Result<()> {
        if op == "restore" {
            self.clear_restore_path(input).await?;
        }
        if op == "restore" && matches!(self.marker.checkout_state.as_str(), "ready" | "removing") {
            if !self.dir.try_exists()? {
                self.finish_missing().await?;
            } else if self.marker.checkout_state == "removing" {
                self.verify().await?;
                self.transition("ready")?;
            }
        }
        if self.marker.checkout_state == "ready" {
            self.verify().await?;
            return Ok(());
        }
        if self.marker.checkout_state == "removed" {
            ensure!(op == "restore", "restore removed worktree explicitly");
        }
        if matches!(self.marker.checkout_state.as_str(), "queued" | "removed") {
            let target = match self.recovery.take() {
                Some(request) if self.marker.checkout_state == "queued" => {
                    self.retired_target(request).await?
                }
                _ => self.target().await?,
            };
            if let Some(revision) = input["expected_head"].as_str() {
                ensure!(revision == target, "checkout revision mismatch");
            }
            if self.dir.try_exists()? {
                ensure!(
                    op == "restore" && self.known,
                    "worktree path already occupied"
                );
                if restore::holds_checkout(&self.dir)? {
                    ensure!(self.verify().await? == target, "existing checkout moved");
                } else {
                    self.move_aside()?;
                }
            }
            self.marker.expected_head = target.clone();
            self.marker.checkout_target = target;
            self.marker.starting_head = self
                .repo
                .resolve(&format!("refs/heads/{}", self.marker.branch))
                .await?;
            self.transition("initializing")?;
        }
        if self.marker.checkout_state == "initializing" {
            let branch = &self.marker.branch;
            let target = revision(&self.marker.expected_head)?;
            let fresh = !self.dir.try_exists()?;
            if fresh {
                let local = self.repo.resolve(&format!("refs/heads/{branch}")).await?;
                let parent = self.dir.parent().unwrap();
                fs::create_dir_all(parent)?;
                if local.is_some() {
                    git(
                        &self.repo.base,
                        &["worktree", "add", text(&self.dir)?, branch],
                    )
                    .await?;
                } else {
                    git(
                        &self.repo.base,
                        &["worktree", "add", "-b", branch, text(&self.dir)?, target],
                    )
                    .await?;
                }
            } else if op == "restore" {
                self.finish_creation().await?;
            }
            let current = self.verify().await?;
            ensure!(
                self.status().await?.is_empty(),
                "interrupted checkout contains edits"
            );
            if current != target {
                ensure!(
                    self.marker.starting_head.as_ref() == Some(&current),
                    "interrupted checkout head moved"
                );
                ensure!(
                    self.repo.ancestor(&current, target).await?,
                    "checkout history diverged"
                );
                git(&self.dir, &["merge", "--ff-only", target]).await?;
            }
            ensure!(self.verify().await? == target, "checkout head mismatch");
            self.marker.starting_head = None;
            self.transition("checkout_ready")?;
        }
        ensure!(
            self.marker.checkout_state == "checkout_ready",
            "setup needs explicit retry"
        );
        if defer_setup {
            return Ok(());
        }
        self.run_setup(input).await
    }

    async fn run_setup(&mut self, row: &Value) -> Result<()> {
        ensure!(
            self.known
                && matches!(
                    self.marker.checkout_state.as_str(),
                    "ready" | "checkout_ready" | "setup_running"
                ),
            "not ready for setup"
        );
        let head = self.verify().await?;
        if self.marker.checkout_state != "ready" {
            ensure!(head == self.marker.expected_head, "checkout head moved");
        }
        self.transition("setup_running")?;
        setup(&self.dir, row["setup_command"].as_str().unwrap_or_default()).await?;
        ensure!(self.verify().await? == head, "setup moved HEAD");
        self.transition("ready")
    }

    async fn ignored(&self) -> Result<Vec<String>> {
        let ignored = self
            .paths(&[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ])
            .await?;
        Ok(ignored
            .into_iter()
            .filter(|name| !generated(name))
            .collect())
    }

    fn keep_ignored(&mut self, names: &[String]) -> Result<()> {
        let slot = self.kept_slot()?;
        fs::create_dir(&slot)?;
        self.record_slot(&slot)?;
        for name in names {
            let from = inside(&self.dir, name)?;
            let to = inside(&slot, name)?;
            ensure!(from.is_file() && !to.try_exists()?, "unsafe ignored file");
            fs::create_dir_all(to.parent().context("missing parent")?)?;
            fs::rename(from, to)?;
        }
        Ok(())
    }

    fn validate_files(dir: &Path, paths: &BTreeSet<String>) -> Result<regex::bytes::Regex> {
        ensure!(
            !paths.is_empty() && paths.len() <= 1000,
            "unexpected snapshot size"
        );
        let sensitive_name = regex::Regex::new(
            r"(?i)(?:^|/)(?:\.env.*|credentials.*|id_rsa.*|.*\.(?:key|pem|p12))$",
        )?;
        let sensitive = regex::bytes::Regex::new(concat!(
            r"(?i)-----BEGIN .*PRIVATE KEY-----|(?:password|token|secret|api[_-]?key)\s*[:=]",
            r"|(?:gh[pousr]_|github_pat_)[a-z0-9_]{20,}|AKIA[a-z0-9]{16}|sk-[a-z0-9_-]{24,}"
        ))?;
        for name in paths {
            ensure!(!sensitive_name.is_match(name), "unsafe snapshot name");
            let path = inside(dir, name)?;
            if path.try_exists()? {
                ensure!(
                    path.is_file() && path.metadata()?.len() <= 2_000_000,
                    "unsafe file"
                );
                ensure!(
                    !sensitive.is_match(&fs::read(path)?),
                    "unsafe snapshot contents"
                );
            }
        }
        Ok(sensitive)
    }

    /// Preserve the index before staging the working copy. Each step leaves
    /// a normal commit on the local task branch so a retry can resume there.
    async fn snapshot(&self) -> Result<()> {
        let staged = self
            .paths(&[
                "diff",
                "--cached",
                "--no-renames",
                "--name-only",
                "-z",
                "HEAD",
            ])
            .await?;
        let mut paths = self
            .paths(&["diff", "--no-renames", "--name-only", "-z"])
            .await?;
        paths.extend(
            self.paths(&["ls-files", "--others", "--exclude-standard", "-z"])
                .await?,
        );
        paths.extend(staged.iter().cloned());
        let sensitive = Self::validate_files(&self.dir, &paths)?;
        if !staged.is_empty() {
            let index = self.paths(&["ls-files", "--stage", "-z"]).await?;
            for entry in index {
                let (meta, name) = entry.split_once('\t').context("invalid index")?;
                if staged.contains(name) {
                    let mut fields = meta.split_whitespace();
                    ensure!(
                        matches!(fields.next(), Some("100644" | "100755")),
                        "unsafe index mode"
                    );
                    let oid = revision(fields.next().context("missing index object")?)?;
                    let blob = git(&self.dir, &["cat-file", "blob", oid]).await?;
                    ensure!(
                        !sensitive.is_match(blob.as_bytes()),
                        "unsafe staged contents"
                    );
                }
            }
            git(
                &self.dir,
                &["commit", "-m", "Preserve staged fixture changes"],
            )
            .await?;
        }
        if !git(&self.dir, &["status", "--porcelain", "-z"])
            .await?
            .is_empty()
        {
            git(&self.dir, &["add", "--all", "--", "."]).await?;
            git(
                &self.dir,
                &["commit", "-m", "Preserve unstaged fixture changes"],
            )
            .await?;
        }
        Ok(())
    }

    /// Status may trust cached metadata or index flags. Check the original
    /// merge tree except for edits reserved for a snapshot. At removal the
    /// saved commit must match every tracked file without exceptions.
    async fn verify_tracked_bytes(&self, saved: &str, edits: &BTreeSet<String>) -> Result<()> {
        let tree = git(&self.dir, &["ls-tree", "-r", "-z", saved]).await?;
        let mut files = Vec::new();
        for entry in tree.split_terminator('\0') {
            let (meta, name) = entry.split_once('\t').context("invalid tree entry")?;
            if edits.contains(name) {
                continue;
            }
            let mut fields = meta.split_whitespace();
            let mode = fields.next().context("missing file mode")?;
            let file = inside(&self.dir, name)?;
            ensure!(
                matches!(mode, "100644" | "100755")
                    && fields.next() == Some("blob")
                    && file.is_file(),
                "unsupported or missing tracked file"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let executable = file.metadata()?.permissions().mode() & 0o111;
                ensure!(
                    executable == if mode == "100755" { 0o111 } else { 0 },
                    "tracked mode changed during cleanup"
                );
            }
            let oid = revision(fields.next().context("missing blob id")?)?;
            files.push((name, oid));
        }
        // Each path is bounded by inside(). Keep each command below 64 KiB.
        for batch in files.chunks(64) {
            let mut args = vec!["hash-object", "--no-filters", "--"];
            args.extend(batch.iter().map(|&(name, _)| name));
            let actual = git(&self.dir, &args).await?;
            ensure!(
                actual.lines().eq(batch.iter().map(|&(_, oid)| oid)),
                "tracked bytes changed during cleanup"
            );
        }
        Ok(())
    }

    async fn remove(&mut self, row: &Value) -> Result<()> {
        self.remove_with(row, None, async |_| Ok(())).await
    }

    async fn remove_with(
        &mut self,
        row: &Value,
        relocation: Option<Relocation<'_>>,
        before_byte_check: impl AsyncFn(&Path) -> Result<()>,
    ) -> Result<()> {
        ensure!(self.known, "unknown checkout");
        let moved = relocation.is_some();
        let release = row["release"] == true;
        ensure!(
            row["busy"] != true
                && row["closed"] != false
                && (release || row["task_closed"] != false),
            "cleanup deferred"
        );
        if matches!(self.marker.checkout_state.as_str(), "ready" | "removing")
            && !self.dir.try_exists()?
        {
            ensure!(row["still_closed"] != false, "task reopened");
            if moved {
                ensure!(
                    self.marker.checkout_state == "removing",
                    "moved checkout missing before save"
                );
                let copy = self.source_head(&self.wip_ref()).await?;
                ensure!(
                    copy.is_some() && copy == self.marker.backup_head,
                    "missing saved checkout"
                );
            }
            return self.finish_missing().await;
        }
        if self.marker.checkout_state == "removing" {
            self.verify().await?;
            self.transition("ready")?;
        }
        if self.marker.checkout_state == "removed" {
            return Ok(());
        }
        ensure!(
            self.marker.checkout_state == "ready",
            "kept unfinished checkout"
        );
        self.follow_branch().await?;
        let head = self.verify().await?;
        ensure!(
            !inside(&self.registration()?, "locked")?.try_exists()?,
            "worktree is locked"
        );
        plain_folder(&self.dir)?;
        let ignored = self.ignored().await?;
        ensure!(
            ignored.is_empty()
                || moved
                || row["left_behind"] == true
                || row["detail"]["left_behind"] == true,
            "kept ignored files"
        );
        let saved = if release {
            ensure!(ignored.is_empty(), "kept ignored files");
            self.check_release(&head).await?;
            head
        } else {
            self.clear_merge(row["task_closed"] == true).await?;
            if !git(&self.dir, &["status", "--porcelain", "-z"])
                .await?
                .is_empty()
            {
                ensure!(row["task_closed"] == true, "kept dirty checkout");
                if self.marker.before_snapshot.is_none() {
                    self.marker.before_snapshot = Some(head.clone());
                    self.transition("ready")?;
                }
                self.snapshot().await?;
            }
            let saved = self.verify().await?;
            if moved
                || !self
                    .repo
                    .ancestor(&saved, "refs/remotes/origin/main")
                    .await?
            {
                self.preserve().await?;
            }
            saved
        };
        ensure!(row["still_closed"] != false, "task reopened");
        if let Some(relocation) = relocation {
            before_byte_check(&self.dir).await?;
            // WIP is required. A refused fast-forward still leaves the
            // previous branch intact and the exact recovery commit in WIP.
            self.confirm_moved_save(&saved, relocation.publish_topic)
                .await?;
        }
        before_byte_check(&self.dir).await?;
        if !ignored.is_empty() {
            self.keep_ignored(&ignored)?;
        }
        self.verify_tracked_bytes(&saved, &BTreeSet::new()).await?;
        let current = self.verify().await?;
        ensure!(
            saved == current
                && git(&self.dir, &["status", "--porcelain", "-z"])
                    .await?
                    .is_empty()
                && self.ignored().await?.is_empty(),
            "worktree changed during cleanup"
        );
        self.transition("removing")?;
        git(&self.repo.base, &["worktree", "remove", text(&self.dir)?]).await?;
        self.transition("removed")
    }
}

impl Jobs {
    pub async fn worktree(&self, operation: &str, input: &Value) -> Result<Value> {
        if operation == "attach" {
            return self.attach_worktree(input).await;
        }
        if operation == "backup" {
            // Never hold a checkout while its repository may be stalled.
            self.copy_worktree(input).await?;
            return self.operate("inspect", input, false).await;
        }
        self.operate(operation, input, false).await
    }

    pub(crate) async fn restore_pending(&self, row: &Value) -> Result<Value> {
        ensure!(
            row["free_bytes"]
                .as_u64()
                .is_none_or(|n| n >= 5 * 1024 * 1024 * 1024),
            "restore needs 5 GB free"
        );
        self.operate("restore", row, true).await
    }

    async fn operate(&self, operation: &str, input: &Value, defer_setup: bool) -> Result<Value> {
        let name = input["repo"]
            .as_str()
            .context("local repository name required")?;
        let repo = Repository::new(&self.root, name)?;
        let _repository = if matches!(operation, "sync" | "refresh") {
            repo.hold(&self.root).await?
        } else {
            lock(&self.root, &format!("repository:{}", repo.name))?
        };
        match operation {
            "seed" => return repo.seed(input).await,
            "sync" | "refresh" => return repo.sync().await,
            "adopt" => return repo.adopt().await,
            "heal" | "repair" => return repo.repair(&self.root, operation == "repair").await,
            _ => repo.verify()?,
        }
        if matches!(
            operation,
            "session_open" | "session_park" | "session_prune" | "session_moved"
        ) {
            return session::operate(&self.root, repo, operation, input).await;
        }
        let link = input["link_id"]
            .as_str()
            .or_else(|| input["id"].as_str())
            .or_else(|| input["task_id"].as_str())
            .unwrap_or("task");
        let _link = lock(&self.root, &format!("link:{link}"))?;
        let recovery = if matches!(operation, "prepare" | "add") {
            retired::request(input)?
        } else {
            None
        };
        let mut tree = Tree::load_for(&self.root, repo, input, recovery).await?;
        let _tree = lock(&self.root, &format!("worktree:{}", tree.marker.path))?;
        if session::reserved(&tree.marker) {
            ensure!(
                tree.known
                    && matches!(
                        operation,
                        "inspect" | "edit" | "commit" | "finish" | "catch_up"
                    ),
                "reserved session checkout"
            );
        }
        if tree.known && backup::absorb(&self.root, &mut tree.marker) {
            save(&tree.file, &tree.marker)?;
        }
        let stamped = tree.marker.report.stamp(input);
        if !matches!(operation, "remove" | "restore") {
            tree.follow_branch().await?;
        }
        let previous_slots = tree.marker.kept_folders.len();
        match operation {
            "add" | "prepare" | "restore" => {
                tree.materialize_checkout(operation, input, defer_setup)
                    .await?
            }
            "setup" => tree.run_setup(input).await?,
            "finish" | "catch_up" => tree.finish(operation, input).await?,
            "remove" => {
                ensure!(
                    !crate::integrations::Integrations::pending_under(
                        self.root.parent().context("missing fixture root")?,
                        &tree.dir
                    ),
                    "pending file publication"
                );
                tree.remove(input).await?;
            }
            "inspect" => {}
            "edit" | "commit" => {
                ensure!(
                    tree.known && tree.marker.checkout_state == "ready",
                    "checkout not ready"
                );
                tree.verify().await?;
                if !input["files"].is_null() {
                    put_files(&tree.dir, &input["files"])?;
                }
                if operation == "commit" {
                    git(&tree.dir, &["add", "-A", "--", "."]).await?;
                    git(&tree.dir, &["commit", "-m", "Synthetic task revision"]).await?;
                }
            }
            _ => bail!("unknown local worktree operation"),
        }
        let mut result = tree.inspect().await;
        if (operation == "restore" || tree.marker.kept_folders.len() > previous_slots)
            && let Ok(answer) = &mut result
        {
            kept::annotate(&tree.dir, input, answer);
        }
        if tree.known {
            tree.record_inspection(result.as_ref().ok(), stamped)?;
        }
        result
    }
}
