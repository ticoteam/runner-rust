//! Release templates are fixture data. A runner instance shares retry history
//! and outstanding publications among its workers. Neither survives restart.
use crate::{
    hub::{Hub, segment},
    jobs::Jobs,
    placement::Lane,
    state::Config,
    turn::Control,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const RETRY: Duration = Duration::from_secs(120);
const STAMP: &str = ".tico-template.json";
const AGENT: &str = "AGENTS.md";

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn named<'a>(bot: &str, config: &'a Value) -> &'a str {
    match string(&config["template"]) {
        "" => match bot {
            "assistant" => "assistant",
            "botops" => "agent-ops",
            "librarian" => "librarian",
            _ => "",
        },
        name => name,
    }
}

pub fn eligible(bot: &str, config: &Value) -> bool {
    !named(bot, config).is_empty()
}

fn repository(bot: &str, row: &Value) -> String {
    [
        &row["config"]["repo"],
        &row["worktree"]["repo"],
        &row["repository"],
    ]
    .into_iter()
    .map(string)
    .find(|s| !s.is_empty())
    .map_or_else(|| format!("fixtures/{bot}"), str::to_owned)
}

fn task_lane(attempt: &Value) -> bool {
    !attempt["worktree"].is_null()
        || Lane::of(attempt).is_ok_and(|lane| lane.name.starts_with("task:"))
}

struct Tried {
    generation: Value,
    when: Instant,
    problem: Option<String>,
}

#[derive(Default)]
struct State {
    tried: HashMap<String, Tried>,
    refreshed: BTreeSet<String>,
    pending: HashMap<String, (String, String)>,
}

struct Inner {
    hub: Hub,
    jobs: Jobs,
    settings: Value,
    state: Mutex<State>,
}

#[derive(Clone, Default)]
pub struct Catalog(Option<Arc<Inner>>);

impl Catalog {
    pub fn new(config: &Config, hub: Hub) -> Result<Self> {
        let settings = &config.integrations["catalog"];
        if !settings.is_object() {
            return Ok(Self::default());
        }
        Ok(Self(Some(Arc::new(Inner {
            hub,
            jobs: Jobs::new(&config.store()?.0)?,
            settings: settings.clone(),
            state: Mutex::default(),
        }))))
    }

    pub fn unpushed(&self, bot: &str) -> bool {
        self.0
            .as_ref()
            .is_some_and(|c| c.state.lock().unwrap().pending.contains_key(bot))
    }

    pub async fn bootstrap(&self, assignments: &mut Value) {
        let Some(c) = &self.0 else { return };
        let rows = if assignments.is_object() {
            assignments.get_mut("assignments")
        } else {
            Some(assignments)
        };
        for entry in rows.and_then(Value::as_array_mut).into_iter().flatten() {
            let Ok(bot) = segment(string(&entry["bot"])).map(str::to_owned) else {
                continue;
            };
            let mine = string(&c.settings["runner_id"]);
            if mine.is_empty()
                || entry["runner_id"] != mine
                || entry["assigned_here"] == false
                || !eligible(&bot, &entry["config"])
            {
                c.state.lock().unwrap().tried.remove(&bot);
                continue;
            }
            if let Some(present) = c.materialize(&bot, entry).await {
                entry["repository_present"] = json!(present);
            }
        }
    }

    pub fn readiness(&self, readiness: &mut Value) {
        let Some(c) = &self.0 else { return };
        let Some(bots) = readiness["bots"].as_object_mut() else {
            return;
        };
        let state = c.state.lock().unwrap();
        for (bot, row) in bots {
            if row["repository_present"] == false
                && let Some(reason) = state.tried.get(bot).and_then(|t| t.problem.as_ref())
                && let Some(problems) = row["problems"].as_array_mut()
                && let Some(problem) = problems.iter_mut().find(|p| **p == "Missing checkout")
            {
                *problem = json!(reason);
            }
        }
    }

    /// Wait for the sealed repository before claiming a first refresh.
    /// Failed refreshes are nonfatal. A successful file change gates task
    /// placement until the source can supply that commit.
    pub async fn prepare<'a>(
        &self,
        attempt: &'a Value,
        mut stop: watch::Receiver<Control>,
    ) -> Result<Cow<'a, Value>> {
        let mut placement = Cow::Borrowed(attempt);
        let Some(c) = &self.0 else {
            return Ok(placement);
        };
        let bot = string(&attempt["bot"]);
        let config = &attempt["config"];
        if !eligible(bot, config)
            || segment(bot).is_err()
            || !(config.is_object() || config.is_null())
            || !string(&config["shared_from"]).is_empty()
        {
            return Ok(placement);
        }
        let name = repository(bot, attempt);
        let task = task_lane(attempt);
        while *stop.borrow() == Control::Run {
            match c.jobs.catalog_fixture(&name) {
                Ok(repo) => {
                    let first = c.state.lock().unwrap().refreshed.insert(bot.to_owned());
                    if first {
                        let template = c.template(bot, config);
                        let result = if template.card.is_object() {
                            repo.refresh(&template).await
                        } else {
                            Ok((template.missing(), None))
                        };
                        if let Ok((report, head)) = result {
                            if let Some(head) = head {
                                c.state
                                    .lock()
                                    .unwrap()
                                    .pending
                                    .insert(bot.to_owned(), (name.clone(), head));
                            }
                            if !report.is_null() {
                                let path = format!("bots/{bot}/template/refresh");
                                if c.hub.post(&path, &report, "").await.is_err() {
                                    eprintln!("Could not report the synthetic template refresh");
                                }
                            }
                        } else {
                            eprintln!("Could not refresh synthetic template files");
                        }
                    }
                    if attempt["worktree"].is_null()
                        && string(&config["repo"]).is_empty()
                        && repo.present().unwrap_or(false)
                    {
                        placement.to_mut()["config"]["repo"] = json!(name);
                    }
                    if !task || !self.unpushed(bot) {
                        break;
                    }
                    let pending = c.state.lock().unwrap().pending.get(bot).cloned();
                    if let Some((origin, head)) = pending {
                        ensure!(
                            origin == name,
                            "pending refresh belongs to another repository"
                        );
                        if repo.publish(&head).await.is_ok() {
                            c.state.lock().unwrap().pending.remove(bot);
                            break;
                        }
                    }
                }
                Err(error)
                    if matches!(
                        error.downcast_ref::<std::fs::TryLockError>(),
                        Some(std::fs::TryLockError::WouldBlock)
                    ) => {}
                Err(error) if task && self.unpushed(bot) => return Err(error),
                Err(_) => break,
            }
            tokio::select! {
                _ = stop.wait_for(|s| *s != Control::Run) => break,
                _ = tokio::time::sleep(Duration::from_millis(250)) => (),
            }
        }
        Ok(placement)
    }

    pub async fn finish(&self, attempt: &Value) {
        let Some(c) = &self.0 else { return };
        if task_lane(attempt) {
            return;
        }
        let bot = string(&attempt["bot"]);
        let pending = c.state.lock().unwrap().pending.get(bot).cloned();
        if let Some((name, head)) = pending
            && name == repository(bot, attempt)
            && let Ok(repo) = c.jobs.catalog_fixture(&name)
            && repo.publish(&head).await.is_ok()
        {
            c.state.lock().unwrap().pending.remove(bot);
        }
    }
}

impl Inner {
    fn template<'a>(&'a self, bot: &'a str, config: &'a Value) -> Template<'a> {
        let catalog = &self.settings["templates"];
        let mut name = named(bot, config);
        if name == "botops" && catalog[name].is_null() {
            name = "agent-ops";
        }
        Template {
            name,
            bot,
            config,
            card: &catalog[name],
            settings: &self.settings,
        }
    }

    async fn materialize(&self, bot: &str, row: &Value) -> Option<bool> {
        let name = repository(bot, row);
        let checkout = self.jobs.catalog_fixture(&name);
        if let Ok(repo) = &checkout
            && repo.present().unwrap_or(false)
        {
            self.state.lock().unwrap().tried.remove(bot);
            return Some(true);
        }
        if let Err(error) = &checkout
            && error.is::<std::fs::TryLockError>()
        {
            return None;
        }
        {
            let mut state = self.state.lock().unwrap();
            let generation = &row["generation"];
            if let Some(last) = state.tried.get(bot)
                && last.generation == *generation
                && last.when.elapsed() < RETRY
            {
                return Some(false);
            }
            state.tried.insert(
                bot.to_owned(),
                Tried {
                    generation: generation.clone(),
                    when: Instant::now(),
                    problem: None,
                },
            );
        }
        let config = &row["config"];
        let mut template = self.template(bot, config);
        let starter = config["materialize"] == true;
        if !template.card.is_object() && starter {
            template.name = "_base";
            template.card = &self.settings["templates"]["_base"];
        }
        let history = string(&row["history"]);
        let moved = row["generation"].as_u64().unwrap_or_default() > 1;
        let seed = (starter
            || template.card["bootstrap"] == true
            || (string(&config["template"]).is_empty() && template.card.is_object()))
            && history != "present"
            && !(history == "unknown" && moved);
        let result = match checkout {
            Ok(repo) => repo.bootstrap(seed.then_some(&template)).await,
            Err(error) => Err(error),
        };
        let mut state = self.state.lock().unwrap();
        if matches!(result, Ok(true)) {
            state.tried.remove(bot);
            return Some(true);
        }
        if result.is_err()
            && let Some(tried) = state.tried.get_mut(bot)
        {
            tried.problem = Some(format!("Could not set up {bot} from the catalog"));
        }
        Some(false)
    }
}

type Files = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stamp {
    template: String,
    files: Files,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    kept: Files,
    #[serde(skip_serializing_if = "String::is_empty")]
    version: String,
}

pub(crate) struct Template<'a> {
    bot: &'a str,
    name: &'a str,
    config: &'a Value,
    card: &'a Value,
    settings: &'a Value,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub writes: Value,
    pub preserve: Vec<String>,
    pub report: Value,
    pub changed: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Text(String),
}

fn release(value: &str) -> Option<([u64; 3], bool, Vec<Part>)> {
    let value = value.trim();
    let value = value.strip_prefix('v').unwrap_or(value);
    let (base, suffix) = value.split_once('-').unwrap_or((value, ""));
    let mut fields = base.split('.');
    let mut version = [0; 3];
    for component in &mut version {
        let field = fields.next()?;
        if !field.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *component = field.parse().ok()?;
    }
    if fields.next().is_some() || (base != value && suffix.is_empty()) {
        return None;
    }
    let mut tail = vec![];
    if !suffix.is_empty() {
        for part in suffix.split('.') {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            tail.push(
                part.parse()
                    .map_or_else(|_| Part::Text(part.into()), Part::Number),
            );
        }
    }
    Some((version, tail.is_empty(), tail))
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

// Only remove a suffix we can reproduce exactly. Preserve hand-edited
// instructions, including edits inside a managed block.
fn template_body(text: &str) -> Option<&str> {
    let (body, _) = text.rsplit_once("\n\n<!-- tico:standing")?;
    [false, true]
        .into_iter()
        .any(|stateless| {
            crate::services::instructions(body, stateless).is_ok_and(|full| full == text)
        })
        .then_some(body)
}

fn personalize(files: &mut Files, instructions: &str, fallback: &str) -> Result<()> {
    let job = instructions
        .split_inclusive('\n')
        .take_while(|line| line.trim_end() != "## Job description")
        .map(str::len)
        .sum::<usize>();
    if job < instructions.len()
        && let Some(agent) = files.get_mut(AGENT)
    {
        *agent = format!(
            "{}\n\n{}\n",
            agent.trim_end_matches('\n'),
            instructions[job..].trim_end_matches('\n')
        );
    }
    let mailbox = [instructions, fallback]
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| line.strip_prefix("Mailbox:"))
        .map(str::trim)
        .find(|s| s.contains('@') && s.len() <= 200 && !s.contains(char::is_whitespace));
    if let Some(address) = mailbox {
        for text in files.values_mut() {
            *text = text.replace("{{mailbox}}", address);
        }
    }
    ensure!(
        files.values().all(|v| v.len() <= 1_000_000)
            && files.values().map(String::len).sum::<usize>() <= 5_000_000,
        "expanded template too large"
    );
    Ok(())
}

fn product(path: &str) -> bool {
    path == AGENT
        || ["skills/", ".claude/skills/", "playbooks/"]
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

fn offered(path: &str) -> bool {
    product(path)
        || path == ".claude/settings.json"
        || (path.starts_with("knowledge/") && path != "knowledge/company.md")
}

fn validate<'a>(paths: impl Iterator<Item = &'a String>) -> Result<()> {
    let mut unique = BTreeSet::new();
    for path in paths {
        ensure!(
            path.len() <= 240
                && (offered(path) || matches!(path.as_str(), "bot.yaml" | "knowledge/company.md"))
                && path.split('/').all(|part| {
                    !part.ends_with('.')
                        && !part.to_ascii_lowercase().starts_with(".git")
                        && segment(part).is_ok()
                })
                && unique.insert(path.to_ascii_lowercase()),
            "invalid template path"
        );
        ensure!(unique.len() <= 500, "template too large");
    }
    for path in &unique {
        for (index, _) in path.match_indices('/') {
            ensure!(!unique.contains(&path[..index]), "file and folder collide");
        }
    }
    Ok(())
}

impl Template<'_> {
    fn missing(&self) -> Value {
        if string(&self.config["template"]).is_empty()
            || self.config["template_missing"] == self.name
        {
            return Value::Null;
        }
        json!({"template":self.name,"missing":true})
    }

    fn render(&self) -> Result<Files> {
        let mut files: Files = if self.name == "_base" && self.card.is_null() {
            Files::new()
        } else {
            serde_json::from_value(self.card["files"].clone())?
        };
        validate(files.keys())?;
        let display = [&self.config["display_name"], &self.card["name"]]
            .into_iter()
            .map(string)
            .find(|s| !s.is_empty())
            .unwrap_or(self.bot);
        let names = &self.settings["names"];
        let mut size = 0;
        for content in files.values_mut() {
            ensure!(content.len() <= 1_000_000, "template file too large");
            for (field, fallback) in [
                ("bot_name", display),
                ("company_name", "the company"),
                ("assistant_name", "Assistant"),
                ("app_name", "Tico"),
            ] {
                let value = names[field]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(fallback);
                ensure!(value.len() <= 200, "template name too long");
                *content = content.replace(&format!("{{{{{field}}}}}"), value);
                ensure!(content.len() <= 1_000_000, "expanded file too large");
            }
            size += content.len();
            ensure!(size <= 5_000_000, "template too large");
        }
        Ok(files)
    }

    pub(crate) fn initial(&self) -> Result<Value> {
        let mut files = self.render()?;
        let instructions = string(&self.config["instructions"]);
        ensure!(instructions.len() <= 100_000, "instructions too long");
        personalize(&mut files, instructions, "")?;
        let stamp = Stamp {
            template: self.name.into(),
            files: files
                .iter()
                .filter(|(path, _)| offered(path))
                .map(|(path, text)| (path.clone(), digest(text)))
                .collect(),
            ..Default::default()
        };
        if !instructions.is_empty() {
            files.insert(
                AGENT.into(),
                format!("{}\n", instructions.trim_end_matches('\n')),
            );
        } else if self.name == "_base" {
            let name = self.config["display_name"].as_str().unwrap_or(self.bot);
            let about = string(&self.config["description"]);
            files.insert(AGENT.into(), format!("# {name}\n\n{about}\n"));
        }
        ensure!(files.contains_key(AGENT), "missing instructions");
        files.insert(STAMP.into(), serde_json::to_string(&stamp)?);
        Ok(serde_json::to_value(files)?)
    }

    pub(crate) fn plan(&self, read: impl Fn(&str) -> Result<Option<String>>) -> Result<Plan> {
        let prior = read(STAMP)?;
        let mut old: Stamp = prior
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        ensure!(
            old.template.is_empty() || old.template == self.name,
            "different template recorded"
        );
        let label = string(&self.settings["release"]);
        let version = release(label);
        let newer = |text: &str| {
            release(text)
                .as_ref()
                .zip(version.as_ref())
                .is_some_and(|(a, b)| a > b)
        };
        if newer(&old.version) {
            return Ok(Plan::default());
        }
        for map in [&mut old.files, &mut old.kept] {
            if let Some(previous) = map.remove("AGENT.md") {
                map.entry(AGENT.into()).or_insert(previous);
            }
        }
        let mut offer = self.render()?;
        offer.retain(|path, _| offered(path));
        let instructions = read(AGENT)?.unwrap_or_default();
        personalize(
            &mut offer,
            template_body(&instructions).unwrap_or(&instructions),
            string(&self.config["instructions"]),
        )?;
        let paths: BTreeSet<_> = offer.keys().chain(old.files.keys()).collect();
        validate(paths.iter().copied())?;
        let mut next = Stamp {
            template: self.name.into(),
            version: if version.is_some() {
                label.to_owned()
            } else {
                old.version.clone()
            },
            ..Default::default()
        };
        let mut plan = Plan::default();
        let target = if version.is_some() { label } else { "" };
        let mut report = json!({"template":self.name,"to_version":target});
        let before = string(&self.config["template_version"]);
        let mut notify = !string(&self.config["template_missing"]).is_empty()
            || (version.is_some() && before != label && !newer(before));
        for path in paths {
            ensure!(offered(path), "unmanaged stamp path");
            let current = read(path)?;
            let base = old.files.get(path);
            let original = (path == AGENT)
                .then(|| current.as_deref().and_then(template_body))
                .flatten();
            let clean = current.as_deref().map(digest).as_ref() == base
                || original.is_some_and(|body| {
                    base.is_some_and(|stamp| {
                        *stamp == digest(body) || *stamp == digest(&format!("{body}\n"))
                    })
                });
            let change = if let Some(text) = offer.get(path) {
                let hash = digest(text);
                if current.as_ref() == Some(text) {
                    next.files.insert(path.clone(), hash);
                    continue;
                }
                let declined = old.kept.get(path) == Some(&hash);
                let unchanged = declined || base == Some(&hash);
                let replace = self.card["bootstrap"] == true && product(path);
                if unchanged || (!clean && !replace) {
                    if let Some(previous) = base {
                        next.files.insert(path.clone(), previous.clone());
                    }
                    if declined || !unchanged {
                        next.kept.insert(path.clone(), hash);
                    }
                    if unchanged {
                        continue;
                    }
                    "kept"
                } else {
                    if !clean && current.is_some() {
                        plan.preserve.push(path.clone());
                    }
                    plan.writes[path] = if original.is_some() {
                        json!(crate::services::instructions(
                            text,
                            self.config["stateless"] == true
                        )?)
                    } else {
                        json!(text)
                    };
                    next.files.insert(path.clone(), hash);
                    if current.is_some() {
                        "updated"
                    } else {
                        "added"
                    }
                }
            } else if current.is_none() {
                continue;
            } else if clean {
                plan.writes[path] = Value::Null;
                "removed"
            } else {
                "kept"
            };
            notify = true;
            plan.changed |= change != "kept";
            if report[change].is_null() {
                report[change] = json!([]);
            }
            report[change].as_array_mut().unwrap().push(json!(path));
        }
        if prior.is_none() || plan.changed || old.files != next.files || old.kept != next.kept {
            plan.writes[STAMP] = json!(serde_json::to_string(&next)?);
        }
        if notify {
            plan.report = report;
        }
        Ok(plan)
    }
}
