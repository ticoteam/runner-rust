//! Heartbeats carry worktree intentions. The current link determines whether
//! to act. Never infer permission to remove a tree from an action alone.
use super::{Hub, Jobs, Lane, segment};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const LIST: &str = "runners/me/worktrees";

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

fn closed(row: &Value) -> bool {
    matches!(
        row["task_status"].as_str(),
        Some("closed" | "done" | "declined")
    ) || row["bot_state"] == "archived"
        || detail(row).is_ok_and(|d| d["delete_requested"] == true)
}

async fn unchanged(hub: &Hub, row: &Value, link: &str) -> bool {
    let Ok(answer) = hub.get(LIST).await else {
        return false;
    };
    let Some(current) = find(&answer, link) else {
        return false;
    };
    closed(current)
        && detail(current).is_ok_and(|d| {
            d["left_behind"] != true
                && detail(row).is_ok_and(|prior| {
                    d["cleanup_retry_generation"] == prior["cleanup_retry_generation"]
                })
        })
        && ["task_id", "repo", "path", "branch", "owner"]
            .iter()
            .all(|k| current[*k] == row[*k])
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

pub(super) async fn apply(hub: &Hub, jobs: &Jobs, lanes: &[Lane], action: &Value) -> Result<()> {
    let link = segment(action["link_id"].as_str().context("missing link")?)?;
    let answer = hub.get(LIST).await?;
    let row = find(&answer, link).context("worktree link unavailable")?;
    ensure!(
        row["link_id"].is_null() || row["link_id"] == link,
        "conflicting link identity"
    );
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
                && fields["delete_requested"] == true
                && fields["cleanup_retry_generation"] == *generation,
            "cleanup request replaced"
        );
    }
    ensure!(fields["left_behind"] != true, "checkout needs recovery");
    match action["action"].as_str() {
        Some("prepare") if !closed(row) => {
            jobs.prepare_worktree(row, |report| async move {
                hub.patch(path, &proof(report)).await?;
                Ok(())
            })
            .await?;
        }
        Some("remove") if closed(row) => {
            let result = jobs
                .close_checked(row, async || unchanged(hub, row, link).await)
                .await?;
            ensure!(result["state"] == "removed", "checkout still present");
            hub.patch(
                path,
                &json!({"state":"removed","cleanup":true,"setup_pending":false}),
            )
            .await?;
        }
        _ => (),
    }
    Ok(())
}
