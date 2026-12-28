use super::{
    Jobs, digest,
    process::{git, git_status, setup},
    repositories::{Repository, put_files, revision, text},
    storage::{directory, inside, key, lock, read, save},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn safe_path(workspace: &Path, relative: &str) -> Result<PathBuf> {
    let first = relative.split('/').next().unwrap_or("");
    ensure!(
        !first.eq_ignore_ascii_case("repos") && !first.starts_with('.'),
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
    backup_head: Option<String>,
}

struct Tree {
    repo: Repository,
    dir: PathBuf,
    file: PathBuf,
    marker: Marker,
    known: bool,
}

impl Tree {
    async fn load(root: &Path, repo: Repository, row: &Value) -> Result<Self> {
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
            backup_head: None,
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
                ensure!(!known || actual == expected, "registration field mismatch");
            }
        }
        let branch = &marker.branch;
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
        let dir = safe_path(&repo.workspace, &marker.path)?;
        Ok(Self {
            repo,
            dir,
            marker,
            file,
            known,
        })
    }

    fn transition(&mut self, phase: &str) -> Result<()> {
        self.marker.checkout_state = phase.to_owned();
        save(&self.file, &self.marker)?;
        self.known = true;
        Ok(())
    }

    async fn verify(&self) -> Result<String> {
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

    async fn inspect(&self) -> Result<Value> {
        let mut out = serde_json::to_value(&self.marker)?;
        let phase = self.marker.checkout_state.as_str();
        out["setup_pending"] = json!(matches!(phase, "checkout_ready" | "setup_running"));
        if !self.dir.exists() {
            out["state"] = json!(match phase {
                "removed" => "removed",
                "queued" | "initializing" => "pending",
                _ => "missing",
            });
            return Ok(out);
        }
        ensure!(self.known, "unregistered checkout");
        let head = self.verify().await?;
        let status = self.status().await?;
        let counts = git(
            &self.dir,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/remotes/origin/main...HEAD",
            ],
        )
        .await?;
        let mut parts = counts.split_whitespace();
        let behind = parts
            .next()
            .context("missing behind count")?
            .parse::<u64>()?;
        let ahead = parts
            .next()
            .context("missing ahead count")?
            .parse::<u64>()?;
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
        Ok(out)
    }

    fn wip_ref(&self) -> String {
        format!("refs/heads/wip/{}", self.marker.link_id)
    }

    async fn saved_head(&self) -> Result<Option<String>> {
        let reference = self.wip_ref();
        let (status, head) = git_status(
            &self.repo.source,
            &["rev-parse", "--verify", "--quiet", &reference],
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
                &["fetch", "--no-tags", text(&self.repo.source)?, &reference],
            )
            .await?;
            return Ok(Some(head));
        }
        Ok(None)
    }

    async fn target(&self) -> Result<String> {
        let branch = &self.marker.branch;
        let local = self.repo.resolve(&format!("refs/heads/{branch}")).await?;
        let remote = self
            .repo
            .resolve(&format!("refs/remotes/origin/{branch}"))
            .await?;
        let mut selected: Option<String> = None;
        for head in [
            local,
            remote,
            self.saved_head().await?,
            self.marker.backup_head.clone(),
        ]
        .into_iter()
        .flatten()
        {
            revision(&head)?;
            if let Some(previous) = &selected {
                if self.repo.ancestor(&head, previous).await? {
                    continue;
                }
                ensure!(
                    self.repo.ancestor(previous, &head).await?,
                    "separate saved histories"
                );
            }
            selected = Some(head);
        }
        match selected {
            Some(head) => Ok(head),
            None => self
                .repo
                .resolve("refs/remotes/origin/main")
                .await?
                .context("missing default branch"),
        }
    }

    async fn add(&mut self, op: &str, input: &Value) -> Result<()> {
        if op == "attach" {
            ensure!(!self.known, "already registered");
            let head = self.verify().await?;
            self.marker.expected_head = head.clone();
            self.marker.checkout_target = head;
            self.transition("ready")?;
            return Ok(());
        }
        if self.marker.checkout_state == "ready" {
            self.verify().await?;
            return Ok(());
        }
        if self.marker.checkout_state == "removed" {
            ensure!(op == "restore", "restore removed worktree explicitly");
        }
        if matches!(self.marker.checkout_state.as_str(), "queued" | "removed") {
            ensure!(!self.dir.exists(), "worktree path already occupied");
            let target = self.target().await?;
            if let Some(revision) = input["expected_head"].as_str() {
                ensure!(revision == target, "checkout revision mismatch");
            }
            self.marker.expected_head = target.clone();
            self.marker.checkout_target = target;
            self.transition("initializing")?;
        }
        if self.marker.checkout_state == "initializing" {
            let branch = &self.marker.branch;
            let target = revision(&self.marker.expected_head)?;
            if !self.dir.exists() {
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
            }
            let current = self.verify().await?;
            ensure!(
                self.status().await?.is_empty(),
                "interrupted checkout contains edits"
            );
            if current != target {
                ensure!(
                    self.repo.ancestor(&current, target).await?,
                    "checkout history diverged"
                );
                git(&self.dir, &["merge", "--ff-only", target]).await?;
            }
            ensure!(self.verify().await? == target, "checkout head mismatch");
            self.transition("checkout_ready")?;
        }
        ensure!(
            self.marker.checkout_state == "checkout_ready",
            "setup needs explicit retry"
        );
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

    async fn backup(&mut self) -> Result<()> {
        ensure!(
            self.known && self.marker.checkout_state == "ready",
            "checkout not ready"
        );
        let head = self.verify().await?;
        let reference = self.wip_ref();
        let before = self.saved_head().await?;
        if let Some(old) = &before {
            ensure!(
                Some(old) == self.marker.backup_head.as_ref()
                    || self.repo.ancestor(old, &head).await?,
                "backup has unrelated work"
            );
        }
        if before.as_ref() != Some(&head) {
            let lease = format!(
                "--force-with-lease={reference}:{}",
                before.unwrap_or_default()
            );
            git(
                &self.dir,
                &[
                    "push",
                    &lease,
                    text(&self.repo.source)?,
                    &format!("{head}:{reference}"),
                ],
            )
            .await?;
        }
        self.marker.backup_head = Some(head);
        self.transition("ready")
    }

    async fn remove(&mut self, row: &Value) -> Result<()> {
        ensure!(self.known, "unknown checkout");
        ensure!(
            row["closed"] != false && row["busy"] != true && row["release"] != true,
            "cleanup deferred"
        );
        if self.marker.checkout_state == "removed" && !self.dir.exists() {
            return Ok(());
        }
        let inspection = self.inspect().await?;
        ensure!(
            inspection["state"] == "present" && inspection["dirty"] == false,
            "kept unfinished or dirty checkout"
        );
        if inspection["ahead"].as_u64().unwrap_or(0) > 0 {
            self.backup().await?;
        }
        let current = self.verify().await?;
        ensure!(
            inspection["last_commit"] == current && self.status().await?.is_empty(),
            "worktree changed during cleanup"
        );
        git(&self.repo.base, &["worktree", "remove", text(&self.dir)?]).await?;
        self.transition("removed")
    }
}

impl Jobs {
    pub async fn worktree(&self, operation: &str, input: &Value) -> Result<Value> {
        let name = input["repo"]
            .as_str()
            .context("local repository name required")?;
        let repo = Repository::new(&self.root, name)?;
        let _repository = lock(&self.root, &format!("repository:{}", repo.name))?;
        match operation {
            "seed" => return repo.seed(input).await,
            "sync" | "refresh" => return repo.sync().await,
            _ => repo.verify()?,
        }
        let link = input["link_id"]
            .as_str()
            .or_else(|| input["id"].as_str())
            .or_else(|| input["task_id"].as_str())
            .unwrap_or("task");
        let _link = lock(&self.root, &format!("link:{link}"))?;
        let mut tree = Tree::load(&self.root, repo, input).await?;
        let _tree = lock(&self.root, &format!("worktree:{}", tree.marker.path))?;
        match operation {
            "add" | "prepare" | "restore" | "attach" => tree.add(operation, input).await?,
            "setup" => tree.run_setup(input).await?,
            "backup" => tree.backup().await?,
            "remove" => tree.remove(input).await?,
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
        tree.inspect().await
    }
}
