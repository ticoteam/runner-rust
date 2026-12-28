use super::{Hub, hash, items, segment, state, string, subdir};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;

#[derive(Serialize)]
struct File<'a> {
    content: &'a str,
    path: &'a str,
}

fn files(raw: &Value) -> Result<Vec<File<'_>>> {
    let mut contents = Vec::new();
    let mut seen = BTreeSet::new();
    let mut total = 0;
    ensure!(items(raw).len() <= 100, "too many skill files");
    for item in items(raw) {
        let path = item["path"].as_str().context("missing path")?;
        let content = item["content"].as_str().context("missing content")?;
        total += content.chars().count();
        ensure!(
            total <= 90_000 && !content.contains('\0'),
            "invalid content"
        );
        ensure!(
            path.chars().count() <= 200
                && !path.contains(['\\', '\0'])
                && path.split('/').all(|p| !matches!(p, "" | "." | ".."))
                && seen.insert(path),
            "unsafe or duplicate path"
        );
        contents.push(File { content, path });
    }
    ensure!(seen.contains("SKILL.md"), "missing SKILL.md");
    contents.sort_unstable_by_key(|file| file.path);
    Ok(contents)
}

pub fn bundle_sha(raw: &Value) -> Result<String> {
    Ok(hash(serde_json::to_vec(&files(raw)?)?))
}

fn valid(name: &str, sha: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        && sha.len() == 64
        && sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

async fn bundle(hub: &Hub, cache: &Path, sha: &str) -> Result<Value> {
    let path = cache.join(sha);
    if let Ok(value) = state::read::<Value>(&path)
        && bundle_sha(&value).is_ok_and(|digest| digest == sha)
    {
        return Ok(value);
    }
    let mut response = hub.get(&format!("skills/bundles/{sha}")).await?;
    let value = response["files"].take();
    ensure!(bundle_sha(&value)? == sha, "skill hash mismatch");
    state::write(&path, &value)?;
    Ok(value)
}

fn prune(parent: &Path) -> Result<()> {
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry.file_name().to_string_lossy().starts_with("session-")
            && let Ok(age) = entry.metadata()?.modified()?.elapsed()
            && age > Duration::from_secs(2 * 86400)
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Fetch approved synthetic data only. No staged file is executed, added
/// to PATH or installed in a provider's real home.
pub async fn prepare_skills(root: &Path, hub: &Hub, attempt: &Value) -> Result<Option<PathBuf>> {
    timeout(Duration::from_secs(30), prepare(root, hub, attempt)).await?
}

async fn prepare(root: &Path, hub: &Hub, attempt: &Value) -> Result<Option<PathBuf>> {
    let id = segment(string(&attempt["id"]))?;
    let bot = segment(string(&attempt["bot"]))?;
    let route = format!("attempts/{id}/skills");
    let listing = match hub.get(&route).await {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<crate::hub::Refusal>()
                .is_some_and(|r| r.status == 404) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let root = state::temporary(root)?;
    let cache = subdir(&root, "skill-bundles")?;
    let parent = subdir(&subdir(&root, "skill-sessions")?, bot)?;
    prune(&parent)?;
    let dir = tempfile::Builder::new()
        .prefix("session-")
        .tempdir_in(parent)?;
    let skills = dir.path().join(".claude/skills");
    fs::create_dir_all(&skills)?;
    let mut seen = BTreeSet::new();
    let mut staged = Vec::new();
    for item in items(&listing["skills"]) {
        let (name, sha) = (string(&item["name"]), string(&item["sha256"]));
        if !valid(name, sha) || seen.len() >= 100 || !seen.insert(name) {
            continue;
        }
        let Ok(bundle) = bundle(hub, &cache, sha).await else {
            continue;
        };
        for file in files(&bundle)? {
            let dest = skills.join(name).join(file.path);
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::write(dest, file.content)?;
        }
        staged.push(json!({"name":name,"sha256":sha}));
    }
    if staged.is_empty() {
        return Ok(None);
    }
    let agents = subdir(dir.path(), ".agents")?;
    state::write(
        &agents.join("skills.json"),
        &json!({"entries":[{"path":".claude/skills"}]}),
    )?;
    let body = json!({"staged":staged});
    let key = format!(
        "skills-receipt:{id}:{}",
        &hash(serde_json::to_vec(&body)?)[..16]
    );
    let _ = hub.post(&format!("{route}/receipt"), &body, &key).await;
    Ok(Some(dir.keep()))
}
