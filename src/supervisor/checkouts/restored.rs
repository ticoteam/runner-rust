//! Bring back the checkout of a reopened task. The hub hears that the files
//! are there and asks for `prepare` next, which finishes the setup report.
use super::{Hub, Jobs, Refusal, located, proof, reread};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// Only a removed link, or a pending one with no recorded progress, needs its
/// files back. For any other link the action is late, and a new report would
/// undo later progress. A removed link can still show its former progress.
pub(super) fn wanted(row: &Value, fields: &Value) -> bool {
    let queued = fields["checkout_state"] == "queued";
    match row["state"].as_str() {
        Some("removed") => true,
        Some("pending") => {
            queued || (fields["checkout_state"].is_null() && fields["setup_pending"] != true)
        }
        _ => false,
    }
}

/// Defer setup until the hub has received the checkout proof. An earlier
/// runner may have left setup running before it saved that report.
async fn restore(jobs: &Jobs, row: &Value) -> Result<Value> {
    let error = match jobs.restore_pending(row).await {
        Ok(answer) => return Ok(answer),
        Err(error) => error,
    };
    match jobs.worktree("inspect", row).await {
        Ok(held) if held["checkout_state"] == "setup_running" && held["state"] == "pending" => {
            Ok(held)
        }
        _ => Err(error),
    }
}

/// Where earlier files of the checkout went. A restore names the folder when
/// it succeeds. After a failed setup it comes from the local record.
fn kept_note(answer: &Value) -> Option<String> {
    if let Some(note) = answer["restore_source"].as_str() {
        return Some(note.to_owned());
    }
    let folder = answer["kept_folders"].as_array()?.last()?.as_str()?;
    let (_, name) = folder.rsplit_once('/')?;
    Some(format!("Kept earlier files in .left-behind/{name}"))
}

/// Servers from before checkout records refuse those fields by name.
fn lacks_proof(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(|refusal| {
        let detail = refusal.detail.to_lowercase();
        let any = |words: &[&str]| words.iter().any(|word| detail.contains(word));
        refusal.status == 422
            && any(&[
                "checkout_state",
                "expected_head",
                "checkout_target",
                "expected_base",
            ])
            && any(&[
                "extra",
                "unknown field",
                "unexpected field",
                "not permitted",
            ])
    })
}

pub(super) async fn apply(
    hub: &Hub,
    jobs: &Jobs,
    row: &Value,
    link: &str,
    path: &str,
) -> Result<()> {
    located(row)?;
    let answer = restore(jobs, row).await?;
    let note = kept_note(&answer);
    let mut report = proof(answer);
    for field in ["expected_head", "checkout_target", "expected_base"] {
        report[field]
            .as_str()
            .filter(|text| !text.is_empty())
            .context("incomplete checkout proof")?;
    }
    report["state"] = json!("pending");
    report["checkout_state"] = json!("checkout_ready");
    report["setup_pending"] = json!(true);
    report["cleanup"] = json!(false);
    // A task that closed meanwhile still gets the report, since the hub then
    // asks to remove these files. A link that now means another checkout
    // must not receive this one's proof.
    ensure!(
        reread(hub, row, link).await.is_some(),
        "worktree link changed during restore"
    );
    let mut older = json!({"state":"present","cleanup":false,"setup_pending":true});
    if let Some(note) = note {
        report["restore_source"] = json!(note);
        older["restore_source"] = json!(note);
    }
    match hub.patch(path, &report).await {
        Err(error) if lacks_proof(&error) => {
            hub.patch(path, &older).await?;
        }
        other => {
            other?;
        }
    }
    Ok(())
}
