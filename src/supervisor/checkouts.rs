//! Heartbeats carry worktree intentions. The current link determines whether
//! to act. Never infer permission to remove a tree from an action alone.
use super::{Hub, Jobs, Lane, Refusal, segment};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

mod released;
mod restored;
mod retry;
pub(super) use retry::CleanupRetries;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
mod tests;

const LIST: &str = "runners/me/worktrees";
const IDENTITY: [&str; 5] = ["task_id", "repo", "path", "branch", "owner"];

fn find<'a>(answer: &'a Value, link: &str) -> Option<&'a Value> {
    let mut matches = answer["worktrees"]
        .as_array()?
        .iter()
        .filter(|r| r["id"] == link);
    let row = matches.next()?;
    matches.next().is_none().then_some(row)
}

fn detail(row: &Value) -> Result<Value> {
    let fields = match &row["detail_json"] {
        Value::String(s) if !s.is_empty() => serde_json::from_str(s)?,
        dict @ Value::Object(_) => dict.clone(),
        Value::Null => row["detail"].clone(),
        _ => anyhow::bail!("invalid worktree detail"),
    };
    ensure!(
        fields.is_null() || fields.is_object(),
        "invalid worktree fields"
    );
    Ok(fields)
}

// A moved bot leaves an open task behind. Only the recorded destination
// authorizes saving it. A Boolean or malformed value cannot name a move.
fn destination(fields: &Value) -> Result<Option<&str>> {
    match &fields["left_behind"] {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::String(name) => segment(name).map(Some),
        _ => anyhow::bail!("invalid checkout destination"),
    }
}

fn closed(row: &Value) -> bool {
    matches!(
        row["task_status"].as_str(),
        Some("closed" | "done" | "declined")
    ) || row["bot_state"] == "archived"
        || detail(row).is_ok_and(|d| d["delete_requested"] == true)
}

fn permits_topic(row: &Value) -> bool {
    ["task_closed", "prs_finished"]
        .into_iter()
        .all(|field| matches!(&row[field], Value::Null | Value::Bool(false)))
}

fn open_topic(row: &Value, fields: &Value) -> bool {
    row["task_status"] == "open"
        && row["bot_state"] != "archived"
        && fields["left_behind"] != "archived"
        && fields["delete_requested"] != true
        && permits_topic(row)
        && permits_topic(fields)
}

/// The link's newest record, if it still describes the same checkout.
async fn reread(hub: &Hub, row: &Value, link: &str) -> Option<Value> {
    let answer = hub.get(LIST).await.ok()?;
    let current = find(&answer, link)?;
    if !current["link_id"].is_null() && current["link_id"] != link {
        return None;
    }
    IDENTITY
        .iter()
        .all(|k| current[*k] == row[*k])
        .then(|| current.clone())
}

/// Whether the same removal request is still open on the link.
fn same_request(current: &Value, row: &Value) -> bool {
    detail(current).is_ok_and(|now| {
        detail(row).is_ok_and(|prior| {
            destination(&now).is_ok()
                && now["left_behind"] == prior["left_behind"]
                && (!now["left_behind"].is_string()
                    || open_topic(current, &now) == open_topic(row, &prior))
                && now["cleanup_retry_generation"] == prior["cleanup_retry_generation"]
        })
    })
}

async fn unchanged(hub: &Hub, row: &Value, link: &str) -> bool {
    reread(hub, row, link).await.is_some_and(|current| {
        same_request(&current, row)
            && (closed(&current) || detail(&current).is_ok_and(|d| d["left_behind"].is_string()))
    })
}

/// An action repeats the link's identity as it was when the hub queued it.
/// Any field it carries must still match the current link.
fn describes(action: &Value, row: &Value) -> bool {
    fn owner(name: &str) -> &str {
        name.strip_prefix("bot:").unwrap_or(name)
    }
    IDENTITY.into_iter().all(|key| {
        action[key].is_null()
            || action[key] == row[key]
            || (key == "owner"
                && action[key]
                    .as_str()
                    .zip(row[key].as_str())
                    .is_some_and(|(a, b)| owner(a) == owner(b)))
    })
}

fn proof(mut report: Value) -> Value {
    report.as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "checkout_state"
                | "state"
                | "setup_pending"
                | "expected_head"
                | "checkout_target"
                | "expected_base"
        )
    });
    report
}

fn removed() -> Value {
    json!({"state":"removed","cleanup":true,"setup_pending":false})
}

/// Without these a local record would fall back to its default checkout.
fn located(row: &Value) -> Result<()> {
    ensure!(
        ["repo", "path", "branch"]
            .iter()
            .all(|k| row[*k].as_str().is_some_and(|text| !text.is_empty())),
        "incomplete worktree link"
    );
    Ok(())
}

pub(super) async fn apply(
    hub: &Hub,
    jobs: &Jobs,
    lanes: &[Lane],
    action: &Value,
    retries: &mut CleanupRetries,
) -> Result<()> {
    let link = segment(action["link_id"].as_str().context("missing link")?)?;
    let answer = hub.get(LIST).await?;
    retries.retain_listed(&answer);
    let row = find(&answer, link).context("worktree link unavailable")?;
    ensure!(
        row["link_id"].is_null() || row["link_id"] == link,
        "conflicting link identity"
    );
    ensure!(describes(action, row), "worktree action is out of date");
    let task = segment(row["task_id"].as_str().context("missing task")?)?;
    let bot = row["owner"].as_str().context("missing owner")?;
    let fields = detail(row)?;
    let path = format!("tasks/{task}/links/{link}");
    let path = path.as_str();
    let remove = action["action"] == "remove";
    if lanes
        .iter()
        .any(|lane| lane.on_task(task) || (!remove && lane.blocks(bot, task)))
    {
        return Ok(());
    }
    if let Some(generation) = action
        .get("cleanup_retry_generation")
        .filter(|v| !v.is_null())
    {
        ensure!(
            remove
                && generation.as_str().is_some_and(|s| !s.is_empty())
                && fields["delete_requested"] == true
                && fields["cleanup_retry_generation"] == *generation,
            "cleanup request replaced"
        );
    }
    let moved = destination(&fields)?;
    ensure!(
        action["left_behind"].is_null() || action["left_behind"] == fields["left_behind"],
        "checkout destination changed"
    );
    if moved.is_some() {
        located(row)?;
        ensure!(
            remove && action["release"] != true && row["release"] != true,
            "checkout needs recovery"
        );
    }
    match action["action"].as_str() {
        Some("prepare") if !closed(row) => {
            jobs.prepare_worktree(row, |report| async move {
                hub.patch(path, &proof(report)).await?;
                Ok(())
            })
            .await?;
        }
        Some("remove") if moved.is_some() || closed(row) => {
            let relocation = moved.map(|destination| crate::jobs::Relocation {
                destination,
                publish_topic: permits_topic(action) && open_topic(row, &fields),
            });
            let request = action["cleanup_retry_generation"].as_str();
            if retries.waiting(link, request) {
                return Ok(());
            }
            // close_checked first calls the guard after taking all three
            // locks. Contention or a changed request must leave the retry
            // available. Only an authorized preservation failure counts.
            let authorized = AtomicBool::new(false);
            let result = jobs
                .close_checked(row, relocation, async || {
                    let current = unchanged(hub, row, link).await;
                    authorized.store(current, Ordering::Relaxed);
                    current
                })
                .await
                .inspect_err(|_| {
                    if authorized.load(Ordering::Relaxed) {
                        retries.failed(link, request);
                    }
                })?;
            ensure!(result["state"] == "removed", "checkout still present");
            retries.clear(link);
            hub.patch(path, &removed()).await?;
        }
        // The task is still open here. A closed one takes the branch above,
        // which saves unpublished work instead of refusing it.
        Some("remove") if action["release"] == true && released::requested(row) => {
            released::apply(hub, jobs, row, link, path).await?;
        }
        Some("restore") if !closed(row) && restored::wanted(row, &fields) => {
            restored::apply(hub, jobs, row, link, path).await?;
        }
        _ => (),
    }
    Ok(())
}
