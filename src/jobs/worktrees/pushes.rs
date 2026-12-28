//! Count local push receipts for a task. A change to a remote-tracking
//! ref alone is insufficient because another checkout can fetch or push.
use super::{Jobs, Marker, Repository, Tree, git};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn recent_updates(log: &str, since: i64) -> usize {
    log.lines()
        .filter(|line| {
            let Some((selector, "update by push")) = line.split_once('\t') else {
                return false;
            };
            selector
                .strip_suffix('}')
                .and_then(|s| s.rsplit_once("@{"))
                .and_then(|(_, seconds)| seconds.parse::<i64>().ok())
                .is_some_and(|t| t >= since)
        })
        .take(1000)
        .count()
}

fn same_branch(reference: &str, branch: &str) -> bool {
    reference
        .strip_prefix("refs/remotes/")
        .and_then(|tail| tail.split_once('/'))
        .is_some_and(|(remote, name)| !remote.is_empty() && name == branch)
}

impl Jobs {
    async fn count_pushes(&self, marker: &Marker, since: i64) -> Result<usize> {
        let repo = Repository::new(&self.root, &marker.repo)?;
        repo.verify()?;
        let link = json!({"link_id":marker.link_id,"task_id":marker.task_id,
                          "path":marker.path,"branch":marker.branch});
        let tree = Tree::load(&self.root, repo, &link).await?;
        ensure!(tree.known, "missing checkout");
        tree.verify().await?;
        let origin = format!("refs/remotes/origin/{}", marker.branch);
        let upstream = git(
            &tree.dir,
            &["rev-parse", "--symbolic-full-name", "@{upstream}"],
        )
        .await
        .ok()
        .filter(|r| r != &origin && same_branch(r, &marker.branch));
        let mut count = 0;
        for target in std::iter::once(origin).chain(upstream) {
            if let Ok(log) = git(
                &tree.dir,
                &[
                    "reflog",
                    "show",
                    "--date=unix",
                    "--format=%gD%x09%gs",
                    &target,
                    "--",
                ],
            )
            .await
            {
                count += recent_updates(&log, since);
            }
        }
        if count > 0 {
            tree.verify()
                .await
                .context("worktree changed while reading pushes")?;
        }
        Ok(count.min(1000))
    }

    /// Claim links may name just a path. Resolve paths only against validated
    /// local registrations, never an arbitrary Git folder supplied by the hub.
    pub async fn task_pushes(&self, attempt: &Value, listed: &Value, since: i64) -> Vec<Value> {
        let Some(task) = attempt["task"]["id"].as_str().filter(|s| !s.is_empty()) else {
            return vec![];
        };
        let Some(bot) = attempt["bot"].as_str().filter(|s| !s.is_empty()) else {
            return vec![];
        };
        let owner = format!("bot:{bot}");
        let claims = attempt["worktrees"].as_array().into_iter().flatten();
        let extra = listed["worktrees"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|link| link["task_id"] == task && link["owner"] == owner);
        let mut local = HashMap::new();
        for marker in self.registered() {
            if marker.task_id == task && marker.checkout_state == "ready" {
                local
                    .entry(marker.path.clone())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(marker));
            }
        }
        let mut seen = HashSet::new();
        let mut pushes = Vec::new();
        for link in claims.chain(extra) {
            let Some(path) = link["path"].as_str() else {
                continue;
            };
            let Some(Some(marker)) = local.get(path) else {
                continue;
            };
            if [
                ("task_id", task),
                ("owner", owner.as_str()),
                ("repo", marker.repo.as_str()),
                ("link_id", marker.link_id.as_str()),
                ("branch", marker.branch.as_str()),
            ]
            .iter()
            .any(|&(key, expected)| link.get(key).is_some_and(|v| v != expected))
                || !seen.insert(path)
            {
                continue;
            }
            if let Ok(count) = self.count_pushes(marker, since).await
                && count > 0
            {
                pushes.push(json!({"path":path,"count":count}));
            }
        }
        pushes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_receipts_are_exact_inclusive_and_capped() {
        let entry = "refs/remotes/origin/task/one@{101}\tupdate by push\n";
        for bad in ["fetch", "update by push again", "update by push "] {
            assert_eq!(recent_updates(&entry.replace("update by push", bad), 0), 0);
        }
        assert_eq!(recent_updates(entry, 102), 0);
        assert_eq!(recent_updates(&entry.repeat(1001), 101), 1000);
        assert!(same_branch("refs/remotes/second/task/one", "task/one"));
        assert!(!same_branch("refs/remotes/origin/main", "task/one"));
        assert!(!same_branch("refs/remotes/origin/task/one", "one"));
    }
}
