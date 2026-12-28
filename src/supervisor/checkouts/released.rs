//! Free the checkout of a task that is still open. Its bot may come back to
//! it, so nothing is saved on its behalf and anything unpublished keeps it.
use super::{Hub, Jobs, closed, detail, located, removed, reread, same_request};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(super) fn requested(row: &Value) -> bool {
    detail(row).is_ok_and(|fields| fields["release_requested"] == true)
}

pub(super) async fn apply(
    hub: &Hub,
    jobs: &Jobs,
    row: &Value,
    link: &str,
    path: &str,
) -> Result<()> {
    located(row)?;
    // Compare the link with the local record and settle a moved branch first.
    // This can take a while, so ask whether the release still stands after it.
    jobs.worktree("inspect", row).await?;

    let mut input = row.clone();
    input["release"] = json!(true);
    input["task_closed"] = json!(false);
    let result = jobs
        .close_checked(&input, None, async || {
            reread(hub, row, link).await.is_some_and(|current| {
                !closed(&current) && requested(&current) && same_request(&current, row)
            })
        })
        .await?;
    ensure!(result["state"] == "removed", "checkout still present");
    hub.patch(path, &removed()).await?;
    Ok(())
}
