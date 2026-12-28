//! The CLI and turns share Jobs' registration, proof checks and Git locks.
//! A synthetic turn can additionally register links with the loopback hub.
use super::CommandHub as Hub;
use crate::Tree;
use anyhow::{Context, Result, bail, ensure};
use runner_rust::{
    hub::{Refusal, segment},
    jobs::{self, Jobs},
    state::Config,
};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) async fn worktree(path: Option<&Path>, action: &Tree) -> bool {
    match run(path, action).await {
        Ok(row) => {
            println!("{row}");
            true
        }
        Err(error) => {
            println!("{}", json!({"error":failure(&error)}));
            false
        }
    }
}

// Only static local messages and selected protocol fields can go to stdout.
// Never forward arbitrary hub detail, a failed subprocess log or a file path.
fn failure(error: &anyhow::Error) -> Value {
    let Some(reply) = error.downcast_ref::<Refusal>() else {
        let message = error
            .downcast_ref::<&'static str>()
            .copied()
            .unwrap_or("Unable to verify the synthetic worktree");
        return json!({"detail":message});
    };
    if matches!(reply.status, 404 | 405) && matches!(reply.code.as_str(), "protocol" | "http_error")
    {
        return json!({"detail":"The synthetic hub lacks this worktree route"});
    }
    let code = match (reply.status, reply.code.as_str()) {
        (0, _) => "unavailable",
        (_, "protocol") => "http_error",
        _ => segment(&reply.code).unwrap_or("protocol"),
    };
    let mut result = json!({
        "code":code, "status":reply.status, "retryable":reply.retry(),
        "detail":"Synthetic hub request failed"
    });
    if let Some(id) = reply.fields["operation_id"]
        .as_str()
        .and_then(|s| segment(s).ok())
    {
        result["operation_id"] = json!(id);
    }
    for field in ["limit", "retry_after", "retry_after_seconds"] {
        if let Some(n) = reply.fields[field].as_u64() {
            result[field] = json!(n);
        }
    }
    if let Some(id) = reply.fields["wait"]["id"]
        .as_str()
        .and_then(|s| segment(s).ok())
    {
        result["wait"] = json!({"id":id});
    }
    result
}

fn identifier(value: &str) -> Result<&str> {
    ensure!(
        !value.is_empty()
            && value.len() <= 120
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "Invalid task or link identifier"
    );
    Ok(value)
}

async fn task_id(hub: Option<&Hub>, explicit: Option<&str>, turn: &Value) -> Result<String> {
    let Some(task) = explicit.filter(|s| !s.is_empty()) else {
        let current = turn["task_id"]
            .as_str()
            .context("Specify a task with --task")?;
        return Ok(identifier(current)?.to_owned());
    };
    if task.len() == 36
        && let Ok(id) = uuid::Uuid::parse_str(task)
    {
        return Ok(id.to_string());
    }
    let Some(hub) = hub else {
        return Ok(identifier(task)?.to_owned());
    };
    let found = hub.get(&format!("tasks/{}", segment(task)?)).await?;
    let resolved = found["task"]["id"].as_str().context("Unresolved task")?;
    Ok(identifier(resolved)?.to_owned())
}

async fn grant(hub: &Hub, name: &str) -> Result<Value> {
    let reply = hub.get("runners/me/repositories").await?;
    let mut matches = reply["repositories"]
        .as_array()
        .context("Missing fixture repository grants")?
        .iter()
        .filter(|row| {
            row["full_name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
        });
    let repo = matches
        .next()
        .context("Repository is not listed for this turn")?;
    ensure!(matches.next().is_none(), "Ambiguous repository grant");
    ensure!(repo["access"] == "write", "Repository needs write access");
    Ok(repo.clone())
}

fn checkout_fields(link: &Value) -> Result<Value> {
    let detail = link.get("detail_json").unwrap_or(&link["detail"]);
    let decoded: Value = match detail {
        Value::String(s) => serde_json::from_str(s).context("Invalid worktree link detail")?,
        other => other.clone(),
    };
    ensure!(
        decoded.is_null() || decoded.is_object(),
        "Invalid worktree link detail"
    );
    let mut fields = json!({});
    for key in [
        "expected_head",
        "checkout_target",
        "expected_base",
        "checkout_state",
        "setup_pending",
    ] {
        fields[key] = decoded.get(key).unwrap_or(&link[key]).clone();
    }
    Ok(fields)
}

async fn setup_link(hub: &Hub, task: &str, name: &str) -> Result<Value> {
    let reply = hub.get(&format!("tasks/{task}/links")).await?;
    let rows = reply
        .get("links")
        .unwrap_or(&reply)
        .as_array()
        .context("Missing task links")?;
    let mut ready = None;
    for row in rows {
        if row["kind"] != "worktree"
            || !matches!(row["state"].as_str(), Some("pending" | "present"))
            || !row["repo"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
        {
            continue;
        }
        match checkout_fields(row)?["checkout_state"].as_str() {
            Some("setup_failed" | "setup_running" | "checkout_ready" | "initializing") => {
                return Ok(row.clone());
            }
            Some("ready") if ready.is_none() => ready = Some(row.clone()),
            _ => {}
        }
    }
    ready.context("No registered worktree for this task and repository")
}

async fn register(hub: &Hub, op: &str, input: &mut Value, task: &str) -> Result<()> {
    let repo = input["repo"].as_str().context("Missing repository")?;
    let link = match op {
        "setup" => setup_link(hub, task, repo).await?,
        "attach" => {
            let body = json!({"repo":repo, "path":input["path"], "branch":input["branch"]});
            hub.post(&format!("tasks/{task}/worktrees/attach"), &body)
                .await?
        }
        _ => {
            let body = json!({"repo":repo});
            hub.post(&format!("tasks/{task}/worktrees"), &body).await?
        }
    };
    ensure!(
        (link["task_id"].is_null() || link["task_id"] == task)
            && (link["repo"].is_null()
                || link["repo"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(repo))),
        "Unexpected worktree registration"
    );
    let id = link["link_id"]
        .as_str()
        .or_else(|| link["id"].as_str())
        .context("Missing link id")?;
    input["link_id"] = json!(identifier(id)?);
    for field in ["branch", "path"] {
        let value = link[field]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Incomplete worktree link")?;
        ensure!(
            op != "attach" || input[field] == value,
            "Attachment identity changed"
        );
        input[field] = json!(value);
    }
    let proof = checkout_fields(&link)?;
    let state = proof["checkout_state"].as_str().unwrap_or("queued");
    match state {
        "setup_running" | "setup_failed" if op == "add" => {
            bail!("Retry setup explicitly with worktree setup")
        }
        "ready" | "setup_running" | "setup_failed" | "checkout_ready" | "initializing" => {
            for field in ["expected_head", "checkout_target", "expected_base"] {
                ensure!(
                    proof[field].as_str().is_some_and(|s| !s.is_empty()),
                    "Missing worktree proof"
                );
                input[field] = proof[field].clone();
            }
        }
        "queued" => {}
        _ => bail!("Unsupported worktree registration state"),
    }
    input["checkout_state"] = json!(state);
    Ok(())
}

async fn publish(hub: &Hub, row: &Value, failed: bool) -> Result<()> {
    let task = row["task_id"].as_str().context("Missing task id")?;
    let link = row["link_id"].as_str().context("Missing link id")?;
    let body = json!({
        "state":if failed {"pending"} else {"present"},
        "checkout_state":if failed {"setup_failed"} else {"ready"},
        "setup_pending":failed, "path":row["path"],
        "expected_head":row["expected_head"], "expected_base":row["expected_base"],
        "checkout_target":row["checkout_target"]
    });
    hub.patch(&format!("tasks/{task}/links/{link}"), &body)
        .await?;
    Ok(())
}

async fn run(path: Option<&Path>, action: &Tree) -> Result<Value> {
    let cfg = Config::open(path.context("Supply --config for a synthetic turn")?)
        .context("Invalid synthetic worktree configuration")?;
    let settings = &cfg.integrations;
    let turn = &settings["worktree"];
    let hub = if turn.is_null() {
        None
    } else {
        segment(
            turn["bot"]
                .as_str()
                .context("A synthetic turn needs a bot")?,
        )?;
        Some(Hub::new(&cfg.url, 3)?)
    };
    let (op, name, explicit) = match action {
        Tree::Add { repo, task } => ("add", repo.as_str(), task),
        Tree::Setup { repo, task } => ("setup", repo.as_str(), task),
        Tree::Attach { task, .. } => (
            "attach",
            settings["repo"]
                .as_str()
                .context("Missing fixture repository")?,
            task,
        ),
    };
    ensure!(
        jobs::address(name)? == format!("https://github.com/{name}.git"),
        "Expected owner/repository"
    );
    let task = task_id(hub.as_ref(), explicit.as_deref(), turn).await?;
    let mut row = json!({"repo":name, "task_id":task});
    let workspace = jobs::safe_path(cfg.root(), "runner-state/jobs/workspace")?;
    if let Tree::Attach { path, .. } = action {
        let path = Path::new(path);
        let relative = path
            .strip_prefix(&workspace)
            .unwrap_or(path)
            .to_str()
            .context("Invalid path")?;
        let target = jobs::safe_path(&workspace, relative)?;
        ensure!(
            target
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file()),
            "Attach requires a linked checkout"
        );
        row["path"] = json!(relative);
        row["branch"] = turn
            .get("branch")
            .cloned()
            .unwrap_or_else(|| json!(format!("task/{task}")));
    }
    if let Some(hub) = &hub {
        let repo = grant(hub, name).await?;
        row["repo"] = repo["full_name"].clone();
        if op != "attach" {
            ensure!(
                repo["setup_command"].is_null()
                    || matches!(repo["setup_command"].as_str(), Some("" | "true" | "false")),
                "Unsupported synthetic setup command"
            );
            row["setup_command"] = repo["setup_command"].clone();
        }
        register(hub, op, &mut row, &task).await?;
        jobs::safe_path(&workspace, row["path"].as_str().context("Missing path")?)?;
    }
    let root = cfg.store()?.0;
    let jobs = Jobs::new(&root)?;
    if op == "add" && matches!(row["checkout_state"].as_str(), None | Some("queued")) {
        let files =
            &settings["repositories"][row["repo"].as_str().context("Missing repository")?];
        if files.is_object() {
            let source = format!("jobs/sources/{}", jobs::folder(&name.to_ascii_lowercase())?);
            if !jobs::safe_path(&root, &source)?.try_exists()? {
                row["files"] = files.clone();
                jobs.worktree("seed", &row).await?;
            }
            jobs.worktree("sync", &row).await?;
        }
    }
    // Never synthesize a missing local registration from a remote proof.
    let current = row["checkout_state"].as_str().unwrap_or("queued");
    let operation = if current == "ready" {
        "inspect"
    } else if current == "initializing" {
        "add"
    } else {
        op
    };
    if current != "queued" && current != "ready" {
        let local = jobs.worktree("inspect", &row).await?;
        ensure!(
            local["checkout_state"] != "queued",
            "Missing local registration"
        );
        if local["checkout_state"] == "ready" {
            ensure!(local["state"] == "present", "Missing registered worktree");
            if let Some(hub) = &hub {
                publish(hub, &local, false).await?;
            }
            return Ok(local);
        }
    }
    let result = match jobs.worktree(operation, &row).await {
        Ok(result) => result,
        Err(error) => {
            if let Some(hub) = &hub
                && let Ok(local) = jobs.worktree("inspect", &row).await
                && local["checkout_state"] == "setup_running"
                && local["state"] == "pending"
            {
                publish(hub, &local, true).await?;
                bail!("Setup did not finish. Retry with worktree setup");
            }
            return Err(error).context("Unable to verify the synthetic checkout or registration");
        }
    };
    ensure!(
        result["state"] == "present" && result["checkout_state"] == "ready",
        "Missing ready worktree"
    );
    if let Some(hub) = &hub
        && current != "ready"
    {
        publish(hub, &result, false).await?;
    }
    Ok(result)
}
