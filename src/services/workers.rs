use super::{Hub, hash, items, string};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, time::Duration};
use tokio::time::{Instant, timeout};

/// Only synthetic subscriptions and captured fixture replies are accepted.
/// The provider gets no credentials, executable path, environment or tools.
pub(super) fn valid_rewrite(job: &Value) -> Option<&str> {
    let sub = &job["subscription"];
    if sub["synthetic"] != true
        || sub.as_object()?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "synthetic" | "runtime" | "id" | "kind" | "billing"
            )
        })
        || (!sub["billing"].is_null() && sub["billing"] != "subscription")
    {
        return None;
    }
    let model = job["model"].as_str()?;
    let system = job["system"].as_str()?;
    let source = job["source"].as_str()?;
    if model.len() > 128
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || system.trim().is_empty()
        || system.len() > 64 * 1024
        || source.len() > 256 * 1024
        || source.contains('\0')
        || system.contains('\0')
    {
        return None;
    }
    serde_json::from_str::<Value>(source).ok()?;
    let runtime = string(&sub["runtime"]);
    let valid = match runtime {
        "codex" => ["gpt-", "codex-", "o1-", "o3-", "o4-"]
            .iter()
            .any(|p| model.starts_with(*p)),
        "antigravity" => model.starts_with("gemini-") && !model.contains("orchestrator"),
        "claude" => model.starts_with("claude-"),
        _ => false,
    };
    valid.then_some(runtime)
}

pub fn rewrite_result(job: &Value) -> Option<String> {
    valid_rewrite(job)?;
    claude_result(&job["synthetic_reply"])
}

pub(super) fn claude_result(reply: &Value) -> Option<String> {
    if reply["type"] != "result"
        || reply["subtype"] != "success"
        || reply.get("is_error").is_some_and(|e| *e != false)
        || !reply["api_error_status"].is_null()
        || (!reply["errors"].is_null() && !reply["errors"].as_array().is_some_and(Vec::is_empty))
        || (!reply["terminal_reason"].is_null()
            && !matches!(string(&reply["terminal_reason"]), "end_turn" | "completed"))
        || reply.get("tools").is_some()
        || reply.get("permission").is_some()
        || reply["elapsed"].as_u64().unwrap_or(0) >= 25
    {
        return None;
    }
    let text = reply["result"].as_str()?;
    (text.len() <= 4096 && !text.trim().is_empty()).then(|| text.to_owned())
}

pub async fn drain_rewrites(hub: &Hub) -> Result<usize> {
    let mut count = 0;
    let deadline = Instant::now() + Duration::from_secs(80);
    while count < 24 && Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let claim = timeout(
            remaining,
            hub.post("runner-inbox-rewrites/claim", &json!({}), ""),
        )
        .await??;
        let job = &claim["job"];
        if !job.is_object() {
            break;
        }
        let id = string(&job["id"]);
        ensure!(!id.is_empty() && id.len() <= 256, "invalid rewrite claim");
        let body = json!({"id":id, "result":rewrite_result(job)});
        let key = format!("rewrite:{}", hash(id));
        let remaining = deadline.saturating_duration_since(Instant::now());
        timeout(
            remaining,
            hub.post("runner-inbox-rewrites/complete", &body, &key),
        )
        .await??;
        count += 1;
    }
    Ok(count)
}

/// Classify synthetic argv only. The supervisor never scans the host or
/// sends signals to any process found in an assignment.
pub fn broad_search(workspace: &Path, argv: &[&str]) -> bool {
    let Some((name, args)) = argv.split_first() else {
        return false;
    };
    let covers = |v: &str| v.starts_with('/') && workspace.starts_with(v);
    let target = |required: usize| {
        let mut words = args.iter().filter(|arg| !arg.starts_with('-'));
        words.next_back().is_some_and(|v| covers(v)) && words.count() >= required
    };
    match name.rsplit('/').next().unwrap_or("") {
        "rg" => target(usize::from(!args.contains(&"--files"))),
        "grep" | "ugrep" => {
            target(1)
                && args.iter().any(|arg| {
                    matches!(*arg, "--recursive" | "--dereference-recursive")
                        || (arg.starts_with('-')
                            && !arg.starts_with("--")
                            && arg.contains(['r', 'R']))
                })
        }
        "find" | "bfs" => {
            if args
                .windows(2)
                .any(|pair| pair[0] == "-maxdepth" && pair[1].parse::<u32>().is_ok_and(|n| n <= 2))
            {
                return false;
            }
            let mut args = args.iter().copied();
            while let Some(word) = args.next() {
                match word {
                    "-D" | "-S" | "-regextype" => {
                        args.next();
                    }
                    "-H" | "-L" | "-P" | "-E" | "-X" | "-x" => (),
                    s if s.starts_with("-O") || s.starts_with("-j") => (),
                    s if s.starts_with(['-', '!', '(']) => break,
                    s if covers(s) => return true,
                    _ => (),
                }
            }
            false
        }
        _ => false,
    }
}

#[derive(Default)]
pub struct Searches {
    seen: BTreeSet<(u64, u64)>,
    next: Option<Instant>,
}

impl Searches {
    pub fn observe(&mut self, snapshot: &Value) -> Vec<u64> {
        let now = Instant::now();
        if self.next.is_some_and(|next| next > now) {
            return Vec::new();
        }
        self.next = Some(now + Duration::from_secs(20));
        if snapshot["io_psi"].as_f64().unwrap_or_default() < 20.0 {
            self.seen.clear();
            return Vec::new();
        }
        let mut current = BTreeSet::new();
        let workspace = Path::new(
            snapshot["workspace"]
                .as_str()
                .unwrap_or("/fixtures/workspace"),
        );
        for job in items(&snapshot["searches"]) {
            let (Some(pid), Some(started)) = (job["pid"].as_u64(), job["started"].as_u64()) else {
                continue;
            };
            let args = items(&job["args"])
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if job["owned"] == true && job["zombie"] != true && broad_search(workspace, &args) {
                current.insert((pid, started));
            }
        }
        let stop = current
            .intersection(&self.seen)
            .map(|(pid, _)| *pid)
            .collect();
        self.seen = current;
        stop
    }
}
