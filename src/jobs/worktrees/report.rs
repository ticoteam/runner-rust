//! Cache the last Git inspection alongside its registration. A heartbeat
//! reads completed observations without waiting on checkout or backup locks.
use super::{Jobs, Marker, Tree, inside, key, read, revision, save};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs};

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Observation {
    record_updated: Option<String>,
    pub(super) backup_failed: bool,
    checkout: Option<Inspection>,
}

#[derive(Deserialize, Serialize, PartialEq)]
struct Inspection {
    state: String,
    last_commit: Option<String>,
    dirty_files: Option<u64>,
    ahead: Option<u64>,
    behind: Option<u64>,
}

impl Observation {
    pub(super) fn clear_checkout(&mut self) {
        self.checkout = None;
    }

    pub(super) fn stamp(&mut self, input: &Value) -> bool {
        let Some(value) = input.get("updated") else {
            return false;
        };
        let next = value.as_str().filter(|s| s.len() <= 40);
        if self.record_updated.as_deref() == next {
            return false;
        }
        self.record_updated = next.map(str::to_owned);
        true
    }
}

impl Tree {
    pub(super) fn record_inspection(
        &mut self,
        result: Option<&Value>,
        stamped: bool,
    ) -> Result<()> {
        let next = result.map(|row| Inspection {
            state: row["state"].as_str().unwrap_or("unknown").to_owned(),
            last_commit: row["last_commit"].as_str().map(str::to_owned),
            dirty_files: row["dirty_files"].as_u64(),
            ahead: row["ahead"].as_u64(),
            behind: row["behind"].as_u64(),
        });
        if stamped || self.marker.report.checkout != next {
            self.marker.report.checkout = next;
            save(&self.file, &self.marker)?;
        }
        Ok(())
    }
}

impl Marker {
    fn reportable(&self) -> bool {
        self.schema == 1
            && key(&self.link_id).is_ok()
            && matches!(
                self.checkout_state.as_str(),
                "queued"
                    | "initializing"
                    | "checkout_ready"
                    | "setup_running"
                    | "ready"
                    | "removing"
                    | "removed"
            )
            && self.repo.len() <= 200
            && self.repo.split_once('/').is_some_and(|(owner, name)| {
                !owner.is_empty()
                    && !name.is_empty()
                    && owner
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            })
            && !self.branch.is_empty()
            && self.branch.len() <= 200
            && !self.branch.starts_with('/')
            && !self.branch.contains(['\\', ':'])
            && !self.branch.chars().any(char::is_control)
    }

    fn heartbeat(&self) -> Value {
        let snapshot = self.report.checkout.as_ref();
        let state = match self.checkout_state.as_str() {
            "removed" => "removed",
            "ready" => match snapshot.map(|s| s.state.as_str()) {
                Some("present") => "present",
                Some("missing") => "missing",
                _ => "unknown",
            },
            _ => "pending",
        };
        let mut row = json!({
            "link_id":self.link_id, "state":state, "branch":null,
            "checkout_state":self.checkout_state,
        });
        for (field, value) in [
            ("expected_head", Some(&self.expected_head)),
            ("checkout_target", Some(&self.checkout_target)),
            ("expected_base", Some(&self.expected_base)),
            ("backed_up", self.backup_head.as_ref()),
        ] {
            if let Some(sha) = value.filter(|s| revision(s).is_ok()) {
                row[field] = json!(sha);
            }
        }
        if let Some(stamp) = &self.report.record_updated
            && stamp.len() <= 40
        {
            row["record_updated"] = json!(stamp);
        }
        if self.report.backup_failed {
            row["backup_error"] = json!("Could not back up the local worktree");
        }
        if let Some(view) = snapshot
            && view.state == state
            && let Some(head) = view.last_commit.as_deref()
            && revision(head).is_ok()
        {
            row["repo"] = json!(self.repo);
            row["branch"] = json!(self.branch);
            row["last_commit"] = json!(head);
            row["dirty_files"] = json!(view.dirty_files);
            row["ahead"] = json!(view.ahead);
            row["behind"] = json!(view.behind);
        }
        row
    }
}

impl Jobs {
    pub fn heartbeat_worktrees(&self) -> Vec<Value> {
        self.registered().iter().map(Marker::heartbeat).collect()
    }

    pub(super) fn registered(&self) -> Vec<Marker> {
        let Ok(links) = inside(&self.root, "links") else {
            return vec![];
        };
        let Ok(entries) = fs::read_dir(links) else {
            return vec![];
        };
        let mut reports = BTreeMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json")
                || !entry.file_type().is_ok_and(|kind| kind.is_file())
                || !entry.metadata().is_ok_and(|meta| meta.len() <= 65_536)
            {
                continue;
            }
            let Ok(Some(marker)) = read::<Marker>(&path) else {
                continue;
            };
            if !super::session::reserved(&marker)
                && marker.reportable()
                && path.file_stem().and_then(|s| s.to_str()) == Some(marker.link_id.as_str())
            {
                reports.insert(marker.link_id.clone(), marker);
            }
        }
        reports.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn heartbeat_reports_last_inspection_and_last_copy_independently() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let jobs = Jobs::new(temp.path())?;
        assert!(jobs.heartbeat_worktrees().is_empty());
        let mut row = json!({
            "repo":"demo/session", "task_id":"task", "link_id":"linked",
            "updated":"2026-12-28T10:00:00Z", "files":{"file":"base"}
        });
        for op in ["seed", "sync", "add"] {
            jobs.worktree(op, &row).await?;
        }
        let first = jobs.heartbeat_worktrees().remove(0);
        assert_eq!(first["state"], "present");
        assert_eq!(first["record_updated"], row["updated"]);
        assert_eq!(first["branch"], "task/task");
        assert!(!first.as_object().unwrap().contains_key("backed_up"));
        row["files"] = json!({"file":"first"});
        jobs.worktree("commit", &row).await?;
        let backup = jobs.worktree("backup", &row).await?;
        row.as_object_mut().unwrap().remove("updated");
        row["files"] = json!({"file":"second"});
        let latest = jobs.worktree("commit", &row).await?;
        row["files"] = json!({"draft":"uncommitted"});
        jobs.worktree("edit", &row).await?;

        let reopened = Jobs::new(temp.path())?;
        let links = reopened.root.join("links");
        fs::write(links.join("broken.json"), b"{")?;
        fs::copy(links.join("linked.json"), links.join("wrong.json"))?;
        let reports = reopened.heartbeat_worktrees();
        assert_eq!(reports.len(), 1);
        let report = &reports[0];
        assert_eq!(report["link_id"], "linked");
        assert_eq!(report["record_updated"], first["record_updated"]);
        assert_eq!(report["last_commit"], latest["last_commit"]);
        assert_eq!(report["backed_up"], backup["backup_head"]);
        assert_ne!(report["backed_up"], report["last_commit"]);
        assert_eq!(report["dirty_files"], 1);
        assert_eq!(report["ahead"], 2);
        for name in [
            "task_id",
            "path",
            "workspace_path",
            "kept_folders",
            "backup_head",
        ] {
            assert!(report.get(name).is_none());
        }
        row["updated"] = json!("x".repeat(41));
        reopened.worktree("inspect", &row).await?;
        assert!(
            reopened.heartbeat_worktrees()[0]
                .get("record_updated")
                .is_none()
        );
        Ok(())
    }
}
