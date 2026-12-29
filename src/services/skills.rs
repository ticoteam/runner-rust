use super::{Hub, hash, items, segment, state, string, subdir};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::Mutex as AsyncMutex,
    task::{JoinHandle, spawn_blocking},
    time::{Instant, timeout},
};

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
                && Path::new(path)
                    .components()
                    .all(|p| matches!(p, std::path::Component::Normal(_)))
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

pub(crate) fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

fn valid(name: &str, sha: &str) -> bool {
    valid_skill_name(name)
        && sha.len() == 64
        && sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

const SKILLS: &str = ".claude/skills";
const INDEX: &str = r#"{"entries":[{"path":".claude/skills"}]}"#;
const LIMIT: Duration = Duration::from_secs(30);

struct Bundle {
    name: String,
    sha: String,
    raw: Value,
}

// Concurrent attempts can share a missing bundle. Hold only its own gate
// over the request, then let waiters take the normal verified cache path.
type FetchGates = Mutex<BTreeMap<PathBuf, Weak<AsyncMutex<()>>>>;
static FETCHES: LazyLock<FetchGates> = LazyLock::new(Default::default);

fn gate(path: &Path) -> Arc<AsyncMutex<()>> {
    let mut gates = FETCHES.lock().unwrap();
    gates.retain(|_, weak| weak.strong_count() > 0);
    let entry = gates.entry(path.to_owned()).or_default();
    if let Some(current) = entry.upgrade() {
        return current;
    }
    let next = Arc::new(AsyncMutex::new(()));
    *entry = Arc::downgrade(&next);
    next
}

async fn bundle(hub: &Hub, cache: Option<&Path>, sha: &str) -> Result<Value> {
    let path = cache.map(|cache| cache.join(format!("{sha}.json")));
    let _guard = match &path {
        Some(path) => Some(gate(path).lock_owned().await),
        None => None,
    };
    if let Some(path) = path.clone() {
        let digest = sha.to_owned();
        if let Some(hit) = spawn_blocking(move || {
            let value = state::read::<Value>(&path).ok();
            if value
                .as_ref()
                .is_some_and(|v| bundle_sha(v).is_ok_and(|sha| sha == digest))
            {
                return value;
            }
            let _ = fs::remove_file(path);
            None
        })
        .await?
        {
            return Ok(hit);
        }
    }
    let mut response = hub.get(&format!("skills/bundles/{sha}")).await?;
    let raw = response["files"].take();
    let digest = sha.to_owned();
    spawn_blocking(move || {
        ensure!(bundle_sha(&raw)? == digest, "skill hash mismatch");
        if let Some(path) = path {
            let _ = state::write(&path, &raw);
        }
        Ok(raw)
    })
    .await?
}

fn private_id(id: &str) -> bool {
    !id.starts_with('.') && segment(id).is_ok()
}

#[derive(Clone)]
struct Request {
    hub: Hub,
    root: PathBuf,
    bot: String,
    id: String,
}

impl Request {
    async fn read(&self) -> Result<Option<Vec<Bundle>>> {
        if !private_id(&self.id) || self.bot.is_empty() {
            return Ok(None);
        }
        let route = format!("attempts/{}/skills", self.id);
        let listing = match self.hub.get(&route).await {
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
        let root = state::temporary(&self.root)?;
        let cache = subdir(&root, "skill-bundles").ok();
        let mut seen = BTreeSet::new();
        let mut approved = Vec::new();
        for item in items(&listing["skills"]) {
            let (name, sha) = (string(&item["name"]), string(&item["sha256"]));
            if !valid(name, sha) || !seen.insert(name) {
                continue;
            }
            if let Ok(raw) = bundle(&self.hub, cache.as_deref(), sha).await {
                approved.push(Bundle {
                    name: name.to_owned(),
                    sha: sha.to_owned(),
                    raw,
                });
            }
            if seen.len() == 100 {
                break;
            }
        }
        Ok(Some(approved))
    }
}

// A directory maps to None. The complete set of expected children lets us
// reject stale extras without descending into unexpected paths or links.
#[derive(Clone, Default)]
struct Tree<'a>(BTreeMap<PathBuf, Option<&'a str>>);

impl<'a> Tree<'a> {
    fn add(&mut self, path: PathBuf, content: &'a str) -> Result<()> {
        for parent in path.ancestors().skip(1) {
            ensure!(
                self.0.entry(parent.into()).or_default().is_none(),
                "a file shadows a directory"
            );
        }
        ensure!(self.0.insert(path, Some(content)).is_none(), "path clash");
        Ok(())
    }

    fn skill(bundle: &'a Bundle) -> Result<Self> {
        let mut tree = Self::default();
        for file in files(&bundle.raw)? {
            tree.add(file.path.into(), file.content)?;
        }
        Ok(tree)
    }

    fn matches(&self, root: &Path) -> bool {
        let mut count = 1;
        for (path, expected) in &self.0 {
            let dest = if path.as_os_str().is_empty() {
                root.to_owned()
            } else {
                root.join(path)
            };
            let Ok(meta) = dest.symlink_metadata() else {
                return false;
            };
            if let Some(content) = expected {
                if !meta.is_file()
                    || meta.len() != content.len() as u64
                    || fs::read(dest).as_deref().ok() != Some(content.as_bytes())
                {
                    return false;
                }
            } else if meta.is_dir() {
                let Ok(children) = fs::read_dir(dest) else {
                    return false;
                };
                count += children.count();
            } else {
                return false;
            }
        }
        count == self.0.len()
    }

    fn write(&self, root: &Path) -> Result<()> {
        for (path, content) in &self.0 {
            let dest = root.join(path);
            if let Some(content) = content {
                fs::File::create_new(&dest)?.write_all(content.as_bytes())?;
                mode(&dest, 0o644)?;
            } else {
                if !path.as_os_str().is_empty() {
                    fs::create_dir(&dest)?;
                }
                mode(&dest, 0o755)?;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn mode(path: &Path, bits: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(bits))
}

#[cfg(not(unix))]
fn mode(_: &Path, _: u32) -> std::io::Result<()> {
    Ok(())
}

fn session_name(bot: &str, bundles: &[Bundle]) -> String {
    let mut identities = bundles
        .iter()
        .map(|bundle| format!("{}:{}", bundle.name, bundle.sha))
        .collect::<Vec<_>>();
    identities.sort_unstable();
    let digest = hash(identities.join("\n"));
    let owner = if private_id(bot) {
        bot.to_owned()
    } else {
        hash(bot)[..16].to_owned()
    };
    format!("{owner}-{}", &digest[..16])
}

fn prune(parent: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path != keep
            && let Ok(meta) = path.symlink_metadata()
            && let Ok(modified) = meta.modified()
            && modified
                .elapsed()
                .is_ok_and(|age| age > Duration::from_secs(172800))
        {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn publish(root: &Path, bot: &str, bundles: &[Bundle]) -> Result<Option<(PathBuf, Vec<Value>)>> {
    let mut trees = Vec::new();
    let mut layout = Tree::default();
    layout.add(".agents/skills.json".into(), INDEX)?;
    layout.0.insert(SKILLS.into(), None);
    layout.0.insert(".claude".into(), None);
    let mut expected = layout.clone();
    for bundle in bundles {
        if let Ok(tree) = Tree::skill(bundle) {
            let base = Path::new(SKILLS).join(&bundle.name);
            for (path, contents) in &tree.0 {
                let dest = if path.as_os_str().is_empty() {
                    base.clone()
                } else {
                    base.join(path)
                };
                expected.0.insert(dest, *contents);
            }
            trees.push((bundle, tree));
        }
    }
    if trees.is_empty() {
        return Ok(None);
    }
    let parent = subdir(root, "skill-sessions")?;
    mode(&parent, 0o711)?;
    let dir = parent.join(session_name(bot, bundles));
    prune(&parent, &dir);
    let receipt = |b: &Bundle| json!({"name":b.name,"sha256":b.sha});
    if expected.matches(&dir) {
        #[cfg(unix)]
        fs::File::open(&dir)?.set_modified(std::time::SystemTime::now())?;
        return Ok(Some((dir, trees.iter().map(|(b, _)| receipt(b)).collect())));
    }

    let temp = tempfile::tempdir_in(&parent)?;
    layout.write(temp.path())?;
    let mut staged = Vec::new();
    for (bundle, tree) in trees {
        let target = temp.path().join(SKILLS).join(&bundle.name);
        if fs::create_dir(&target).is_err() {
            continue;
        }
        if tree.write(&target).is_ok() {
            staged.push(receipt(bundle));
        } else {
            fs::remove_dir_all(target)?;
        }
    }
    if staged.is_empty() {
        return Ok(None);
    }

    // Publish only complete trees. Keep the old one until the move succeeds.
    let backup = if dir.symlink_metadata().is_ok() {
        let backup = tempfile::tempdir_in(&parent)?;
        fs::rename(&dir, backup.path().join("old"))?;
        Some(backup)
    } else {
        None
    };
    if let Err(error) = fs::rename(temp.path(), &dir) {
        if let Some(backup) = backup {
            let _ = fs::rename(backup.path().join("old"), &dir);
        }
        return Err(error.into());
    }
    Ok(Some((dir, staged)))
}

fn real_dir(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

fn children(dir: &Path, directories: bool) -> Vec<PathBuf> {
    if !real_dir(dir) {
        return Vec::new();
    }
    let mut paths: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| {
                if directories {
                    kind.is_dir()
                } else {
                    kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "md")
                }
            })
        })
        .map(|entry| entry.path())
        .collect();
    paths.sort_unstable();
    paths
}

// Only a bounded prefix is inspected. This is plain markdown metadata,
// including folded text and unquoted hints such as [topic].
fn metadata(path: &Path) -> Option<BTreeMap<String, String>> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(8192)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    let mut fields = BTreeMap::<String, String>::new();
    if lines.next().map(str::trim) != Some("---") {
        return Some(fields);
    }
    let mut last: Option<String> = None;
    for line in lines.take_while(|line| line.trim() != "---") {
        if line.starts_with([' ', '\t']) {
            if let Some(value) = last.as_ref().and_then(|key| fields.get_mut(key)) {
                if !value.is_empty() {
                    value.push(' ');
                }
                value.push_str(line.trim());
            }
        } else if let Some((field, value)) = line.split_once(':')
            && field
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            && field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            let field = field.to_ascii_lowercase();
            let value = match value.trim() {
                ">" | "|" | ">-" | "|-" => "",
                value => value.trim_matches(['\'', '"']),
            };
            fields.insert(field.clone(), value.to_owned());
            last = Some(field);
        }
    }
    Some(fields)
}

fn command(path: &Path, default: &str, skill: bool) -> Option<Value> {
    let fields = metadata(path)?;
    let field = |name: &str| fields.get(name).map(String::as_str).unwrap_or_default();
    if skill && (fields.is_empty() || field("user-invocable").eq_ignore_ascii_case("false")) {
        return None;
    }
    let name = if skill && !field("name").is_empty() {
        field("name")
    } else {
        default
    };
    let name = name.trim().to_ascii_lowercase();
    if name.len() > 64
        || !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-:".contains(&b))
    {
        return None;
    }
    let mut help = field("description")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if help.chars().count() > 80 {
        help = format!("{}…", help.chars().take(79).collect::<String>().trim_end());
    }
    let args = field("argument-hint").chars().take(100).collect::<String>();
    Some(json!({"kind":"harness","name":name,"help":help,"args":args}))
}

fn discover(root: &Path) -> Vec<Value> {
    let claude = root.join(".claude");
    if !real_dir(&claude) {
        return Vec::new();
    }
    let mut menu = Vec::new();
    for directory in children(&claude.join("skills"), true).into_iter().take(60) {
        if let Some(name) = directory.file_name().and_then(|s| s.to_str())
            && let Some(row) = command(&directory.join("SKILL.md"), name, true)
        {
            menu.push(row);
        }
    }
    let commands = claude.join("commands");
    let nested = children(&commands, true)
        .into_iter()
        .flat_map(|dir| children(&dir, false));
    for file in children(&commands, false)
        .into_iter()
        .chain(nested)
        .take(60)
    {
        if let Some(name) = file.file_stem().and_then(|s| s.to_str())
            && let Some(row) = command(&file, name, false)
        {
            menu.push(row);
        }
    }
    menu
}

fn remember(root: &Path, bot: &str, staged: Option<&Path>) -> Result<()> {
    if private_id(bot) {
        let path = subdir(root, "skill-menus")?.join(format!("{bot}.json"));
        let commands = staged.map(discover).unwrap_or_default();
        if commands.is_empty() {
            let _ = fs::remove_file(path);
        } else {
            state::write(&path, &commands)?;
        }
    }
    Ok(())
}

pub fn skill_menu(root: &Path, bot: &str) -> Vec<Value> {
    let dir = root.join("skill-menus");
    if !private_id(bot) || state::temporary(root).is_err() || !real_dir(&dir) {
        return Vec::new();
    }
    state::read(&dir.join(format!("{bot}.json"))).unwrap_or_default()
}

fn repository_menu(root: &Path, repository: &str) -> Vec<Value> {
    let Ok(slug) = crate::jobs::folder(&repository.to_ascii_lowercase()) else {
        return Vec::new();
    };
    if segment(&slug).is_err() || state::temporary(root).is_err() {
        return Vec::new();
    }
    let mut dir = root.to_owned();
    for part in ["jobs", "workspace", "repos", &slug] {
        dir.push(part);
        if !real_dir(&dir) {
            return Vec::new();
        }
    }
    discover(&dir)
}

/// The synthetic Claude command capability is represented by a nonempty
/// command list. Existing commands win name collisions.
pub fn add_skill_commands(root: &Path, bot: &str, repository: &str, row: &mut Value) {
    let mut commands = items(&row["commands"]).to_vec();
    if commands.is_empty()
        || commands.len() >= 30
        || !matches!(string(&row["runtime"]), "claude" | "claude-code")
    {
        return;
    }
    let mut more = Vec::new();
    if row["repository_present"] == true {
        let repository = if repository.is_empty() {
            string(&row["repository"])
        } else {
            repository
        };
        more = repository_menu(root, repository);
    }
    more.extend(skill_menu(root, bot));
    for command in more {
        if commands.len() == 30 {
            break;
        }
        if !string(&command["name"]).is_empty()
            && !commands.iter().any(|c| c["name"] == command["name"])
        {
            commands.push(command);
        }
    }
    row["commands"] = Value::Array(commands);
}

pub fn configure_skills(settings: &mut Value, directory: &Path) {
    settings["company_skills"] = json!(directory);
    for (key, path) in [
        ("add_dirs", directory.to_owned()),
        ("skill_roots", directory.join(SKILLS)),
    ] {
        let mut paths = items(&settings[key]).to_vec();
        let path = json!(path);
        if !paths.contains(&path) {
            paths.push(path);
        }
        settings[key] = Value::Array(paths);
    }
}

type ReadTask = JoinHandle<(Instant, Result<Option<Vec<Bundle>>>)>;

/// A speculative GET can run during checkout, but it cannot publish a
/// directory, update readiness or send a receipt until stage is called.
pub struct SkillDelivery {
    request: Request,
    early: Option<(Instant, ReadTask)>,
}

impl Drop for SkillDelivery {
    fn drop(&mut self) {
        if let Some((_, task)) = &self.early {
            task.abort();
        }
    }
}

pub struct StagedSkills {
    directory: PathBuf,
    receipt: JoinHandle<()>,
}

impl StagedSkills {
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub async fn landed(self) {
        let _ = self.receipt.await;
    }
}

impl SkillDelivery {
    fn new(root: &Path, hub: &Hub, attempt: &Value) -> Self {
        Self {
            request: Request {
                hub: hub.clone(),
                root: root.to_owned(),
                bot: string(&attempt["bot"]).to_owned(),
                id: string(&attempt["id"]).to_owned(),
            },
            early: None,
        }
    }

    pub fn begin(root: &Path, hub: &Hub, attempt: &Value) -> Self {
        let mut delivery = Self::new(root, hub, attempt);
        let request = delivery.request.clone();
        let task = tokio::spawn(async move {
            let read = request.read().await;
            (Instant::now(), read)
        });
        delivery.early = Some((Instant::now(), task));
        delivery
    }

    pub async fn stage(&mut self) -> Option<StagedSkills> {
        let mut remaining = LIMIT;
        let mut ready = None;
        if let Some((start, task)) = &mut self.early {
            let Ok(Ok((finished, read))) = tokio::time::timeout_at(*start + LIMIT, task).await
            else {
                self.early.take()?.1.abort();
                return None;
            };
            remaining = LIMIT.saturating_sub(finished.saturating_duration_since(*start));
            if finished.elapsed() < Duration::from_secs(15) {
                ready = read.ok();
            }
            self.early = None;
        }
        let request = self.request.clone();
        let work = async {
            let bundles = match ready {
                Some(result) => result?,
                None => request.read().await.ok()??,
            };
            let root = request.root.clone();
            let bot = request.bot.clone();
            let (directory, staged) = spawn_blocking(move || {
                let root = state::temporary(&root).ok()?;
                // Serialize pruning, repair and menu publication only. No
                // network operation or receipt runs under this lock.
                static PUBLICATION: Mutex<()> = Mutex::new(());
                let _guard = PUBLICATION.lock().ok()?;
                let result = publish(&root, &bot, &bundles).ok().flatten();
                let _ = remember(&root, &bot, result.as_ref().map(|(dir, _)| dir.as_path()));
                result
            })
            .await
            .ok()??;
            let receipt = tokio::spawn(async move {
                let body = json!({"staged":staged});
                let id = request.id;
                let route = format!("attempts/{id}/skills/receipt");
                let key = format!("skills-receipt:{id}:{}", &hash(body.to_string())[..16]);
                let _ = timeout(LIMIT, request.hub.post(&route, &body, &key)).await;
            });
            Some(StagedSkills { directory, receipt })
        };
        timeout(remaining, work).await.ok().flatten()
    }
}

/// Standalone callers wait for their own receipt. A turn can overlap it
/// with start admission by using SkillDelivery directly.
pub async fn prepare_skills(root: &Path, hub: &Hub, attempt: &Value) -> Result<Option<PathBuf>> {
    let Some(staged) = SkillDelivery::new(root, hub, attempt).stage().await else {
        return Ok(None);
    };
    let dir = staged.directory.clone();
    staged.landed().await;
    Ok(Some(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn stale_speculation_is_discarded_and_stalled_reads_have_one_deadline() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let hub = Hub::new("http://127.0.0.1:12500")?;
        // A rejected id makes the replacement read return before network I/O.
        let attempt = json!({"bot":"demo","id":"."});
        let mut delivery = SkillDelivery::new(root, &hub, &attempt);
        let menu = subdir(root, "skill-menus")?.join("demo.json");
        state::write(&menu, &json!([{"name":"kept"}]))?;
        let start = Instant::now();
        let finished = tokio::spawn(async move { (start, Ok(Some(Vec::new()))) });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(15)).await;
        delivery.early = Some((start, finished));
        assert!(delivery.stage().await.is_none());
        // A stale successful empty listing would have cleared the saved menu.
        assert!(menu.exists());

        let start = Instant::now();
        delivery.early = Some((start, tokio::spawn(std::future::pending())));
        tokio::time::advance(Duration::from_secs(19)).await;
        assert!(delivery.stage().await.is_none());
        assert!(start.elapsed() >= LIMIT);
        assert!(start.elapsed() < LIMIT + Duration::from_secs(1));
        assert!(delivery.early.is_none());
        Ok(())
    }
}
