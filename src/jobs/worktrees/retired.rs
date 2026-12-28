//! A report from a previous machine can describe commits, but cannot
//! establish that this machine already has a checkout.
use super::{Marker, Tree, revision, session};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
pub(super) struct Request {
    branch: String,
    #[serde(default)]
    fallback_branch: String,
    #[serde(default)]
    published_head: Option<String>,
    #[serde(default)]
    published_heads: Vec<String>,
    #[serde(skip)]
    queued: bool,
}

impl Request {
    // The first reply may be lost after the new registration is durable.
    // Only a repeated add/prepare for this exact rename can use the old name.
    pub(super) fn replays(&self, marker: &Marker, branch: &str) -> bool {
        self.queued
            && self.branch == branch
            && marker.recovery_from.as_deref() == Some(branch)
            && marker.branch == self.fallback_branch
    }
}

pub(super) fn request(row: &Value) -> Result<Option<Request>> {
    let decoded: Value;
    let detail = match &row["detail_json"] {
        Value::String(raw) if !raw.is_empty() => {
            decoded = serde_json::from_str(raw).context("invalid checkout detail")?;
            &decoded
        }
        object @ Value::Object(_) => object,
        _ => &row["detail"],
    };
    let Some(value) = detail.get("recovery").or_else(|| row.get("recovery")) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let mut request: Request = serde_json::from_value(value.clone())?;
    let phase = detail
        .get("checkout_state")
        .unwrap_or(&row["checkout_state"]);
    request.queued = phase.is_null() || phase == "queued" || phase == "";
    ensure!(row["branch"].is_string(), "missing recovery branch");
    Ok(Some(request))
}

impl Tree {
    pub(super) async fn retired_target(&mut self, request: Request) -> Result<String> {
        ensure!(request.queued, "missing local checkout registration");
        let original = &request.branch;
        let fallback = &request.fallback_branch;
        if self.marker.branch == *original {
            if let Some(head) = self.retired_history(&request).await? {
                return Ok(head);
            }
        } else {
            ensure!(self.marker.branch == *fallback, "recovery branch mismatch");
            Self::validate_branch(&self.repo, original).await?;
        }

        // Neither a stale tracking ref nor an old local branch should be
        // checked out when the source no longer has any saved history.
        Self::validate_branch(&self.repo, fallback).await?;
        ensure!(fallback != original, "expected a new recovery branch");
        self.marker.branch = fallback.clone();
        ensure!(!session::reserved(&self.marker), "reserved recovery branch");
        let reference = format!("refs/heads/{fallback}");
        ensure!(
            self.repo.resolve(&reference).await?.is_none()
                && self.source_head(&reference).await?.is_none(),
            "recovery branch already exists"
        );
        let main = self
            .source_head("refs/heads/main")
            .await?
            .context("missing recovery default branch")?;
        self.marker.recovery_from = Some(request.branch);
        Ok(main)
    }

    async fn retired_history(&mut self, request: &Request) -> Result<Option<String>> {
        let reference = format!("refs/heads/{}", request.branch);
        let task = self.source_head(&reference).await?;
        let task_id = &self.marker.task_id;
        let short_task = &task_id[..task_id.len().min(8)];
        let link = &self.marker.link_id;
        let short_link = &link[..link.len().min(6)];
        let mut snapshots = Vec::new();
        for name in [
            self.wip_ref(),
            format!("refs/heads/wip/{short_task}-{short_link}"),
            format!("refs/heads/wip/{short_task}"),
        ] {
            if let Some(head) = self.source_head(&name).await? {
                let tracking = name.replacen("refs/heads/", "refs/remotes/origin/", 1);
                snapshots.push((tracking, head));
            }
        }
        if task.is_none() && snapshots.is_empty() {
            return Ok(None);
        }
        let local = self.repo.resolve(&reference).await?;
        let required: Vec<_> = local.iter().chain(&task).collect();
        let mut selected: Option<&String> = None;
        // Require both task tips. An optional snapshot can join two
        // divergent histories, or advance an already compatible branch.
        'next: for tip in required
            .iter()
            .copied()
            .chain(snapshots.iter().map(|(_, head)| head))
        {
            for floor in required.iter().copied().chain(selected) {
                if floor != tip && !self.repo.ancestor(floor, tip).await? {
                    continue 'next;
                }
            }
            selected = Some(tip);
        }
        let head = selected.context("task branch has separate history")?;
        let reports = if request.published_heads.is_empty() {
            request.published_head.as_slice()
        } else {
            &request.published_heads
        };
        for reported in reports.iter().filter(|s| !s.is_empty()) {
            let commit = revision(reported)?;
            ensure!(
                self.repo.ancestor(commit, head).await?,
                "recovery history lacks a published head"
            );
        }
        for (name, snapshot) in &snapshots {
            if !self.repo.ancestor(snapshot, head).await? {
                self.marker.snapshot_skipped = Some(name.clone());
            }
        }
        Ok(Some(head.clone()))
    }
}
