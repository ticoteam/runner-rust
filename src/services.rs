//! Services consume synthetic assignments and a loopback-only Hub.
//! Only fixed fixture operations are performed on this machine.
pub mod inbox;
mod prompts;
mod skills;
mod watchers;
mod workers;

pub use prompts::{PromptState, goal_event, prompt, task_goal, waiting_on};
pub(crate) use skills::valid_skill_name;
pub use skills::{
    SkillDelivery, StagedSkills, add_skill_commands, bundle_sha, configure_skills, prepare_skills,
    skill_menu,
};
pub use watchers::{WatchSpec, events, watcher_child, watchers};
pub use workers::{Searches, broad_search, drain_rewrites, rewrite_result};

use crate::{
    hub::{Hub, segment},
    manifest, state,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use tokio::time::Instant;

fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn rows(assignments: &Value) -> &[Value] {
    items(assignments.get("assignments").unwrap_or(assignments))
}

fn subdir(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(segment(name)?);
    if !path.try_exists()? {
        match fs::create_dir(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "expected a private directory"
    );
    Ok(path)
}

fn config(entry: &Value) -> &Value {
    entry.get("config").unwrap_or(entry)
}

fn declared(entry: &Value) -> Result<Value> {
    match &entry["manifest"] {
        Value::String(yaml) => manifest::parse(yaml),
        Value::Object(_) => Ok(entry["manifest"].clone()),
        Value::Null => Ok(config(entry).clone()),
        _ => anyhow::bail!("invalid bot manifest"),
    }
}

fn eligible(entry: &Value) -> bool {
    entry["state"].as_str().is_none_or(|s| s == "active")
        && !matches!(
            string(&entry["onboarding_state"]),
            "needs_onboarding" | "needs_setup"
        )
        && entry["assigned_here"] != false
}

pub fn readiness(assignments: &Value) -> Value {
    compose_readiness(assignments, |_, _, _| LoginCheck::default())
}

#[derive(Default)]
pub(crate) struct LoginCheck {
    pub profile: Option<String>,
    pub unavailable: bool,
    pub status: Option<&'static str>,
    pub problem: Option<&'static str>,
    pub data_problem: Option<&'static str>,
}

pub(crate) fn subscribed(entry: &Value, runtime: &str) -> bool {
    let canonical = match runtime {
        "agy" => "antigravity",
        "claude-code" => "claude",
        other => other,
    };
    entry["subscribed"] == true
        || entry["subscriptions"][canonical]
            .as_str()
            .is_some_and(|id| !id.is_empty())
}

pub(crate) fn compose_readiness(
    assignments: &Value,
    mut check: impl FnMut(&str, &Value, &Value) -> LoginCheck,
) -> Value {
    let mut bots = BTreeMap::new();
    let mut runtimes = BTreeMap::new();
    for entry in rows(assignments) {
        let Ok(name) = segment(string(&entry["bot"])) else {
            continue;
        };
        let expected = config(entry);
        let runtime = string(&expected["runtime"]);
        let supported = matches!(
            runtime,
            "claude" | "claude-code" | "codex" | "antigravity" | "agy" | "pi"
        );
        let login = check(name, entry, expected);
        let installed = supported && entry["installed"] != false && !login.unavailable;
        let subscribed = subscribed(entry, runtime);
        let status = match login.status {
            Some(state) if state != "ready" => state,
            _ => string(&entry["sign_in"]),
        };
        let account = match status {
            "missing" if subscribed && installed => "ready",
            "missing" => "missing",
            "failed" | "rejected" => "failed",
            "unknown" => "unknown",
            _ => "ready",
        };
        let mut problems = Vec::new();
        if !installed {
            problems.push("Runtime unavailable");
        } else if let Some(problem) = login.problem {
            problems.push(problem);
        } else if !subscribed && let Some(problem) = login.data_problem {
            problems.push(problem);
        } else if !subscribed && status == "rejected" {
            problems.push("Sign-in rejected");
        } else if !subscribed && matches!(account, "failed" | "missing") {
            problems.push("Synthetic sign-in unavailable");
        }
        let worker = name == "relationship-worker" || entry["relationship_worker"] == true;
        let present = !worker && entry["repository_present"] != false;
        if !present && !worker {
            problems.push("Missing checkout");
        }
        let valid = declared(entry).is_ok_and(|doc| {
            (doc["name"].is_null() || expected["name"].is_null() || doc["name"] == expected["name"])
                && manifest::matches_runtime(&doc, expected)
                && watchers(&doc["watchers"]).is_ok()
        });
        if !valid {
            problems.push("Invalid configuration or drift");
        }
        let mut row = json!({
            "ready":problems.is_empty(), "runtime":runtime,"model":string(&expected["model"]),
            "repository":format!("fixtures/{name}"),"repository_present":present,
            "configuration_valid":valid, "repository_revision":string(&entry["repository_revision"]),
            "profile":login.profile.as_deref().unwrap_or_else(|| string(&entry["profile"])),
            "sign_in":account, "problems":problems,"warnings":[]
        });
        if let Some(problem) = login.data_problem {
            row["data_problem"] = json!(problem);
        }
        if !entry["published"].is_null() {
            row["published"] = entry["published"].clone();
        }
        let mut names = BTreeSet::new();
        let commands = ["commands", "repo_commands", "skill_commands"]
            .iter()
            .flat_map(|k| items(&entry[*k]))
            .filter_map(|cmd| {
                let name = string(&cmd["name"]);
                if name.is_empty() || !names.insert(name) {
                    return None;
                }
                Some(json!({"kind":"harness","name":name,
                    "args":string(&cmd["args"]).chars().take(100).collect::<String>(),
                    "help":string(&cmd["help"]).chars().take(80).collect::<String>()}))
            })
            .take(30)
            .collect::<Vec<_>>();
        if !commands.is_empty() {
            row["commands"] = json!(commands);
        }
        if supported {
            runtimes.entry(runtime).or_insert_with(|| {
                json!({
                    "installed":installed, "authenticated":account,
                    "goals":matches!(runtime, "codex"|"claude"|"claude-code")
                })
            });
        }
        bots.insert(name, row);
    }
    json!({"schema_version":1, "bots":bots, "runtimes":runtimes,
        "worktrees":true, "worktree_waits":true, "worktree_recovery":true, "isolated":false})
}

const BEGIN: &str = "<!-- tico:standing";
const END: &str = "<!-- /tico:standing -->";

pub fn instructions(original: &str, stateless: bool) -> Result<String> {
    ensure!(original.len() <= 100_000, "instructions too large");
    let policy = if stateless {
        "Keep no memory between turns."
    } else {
        "Keep durable notes in the bot's own workspace."
    };
    let managed = format!(
        "{BEGIN} -->\nAct on reversible steps. Ask for approval before external actions. {policy}\n{END}"
    );
    match (original.find(BEGIN), original.find(END)) {
        (Some(left), Some(right)) if left < right => {
            ensure!(
                original.matches(BEGIN).count() == 1 && original.matches(END).count() == 1,
                "duplicate managed section"
            );
            Ok(format!(
                "{}{}{}",
                &original[..left],
                managed,
                &original[right + END.len()..]
            ))
        }
        (None, None) => Ok(format!("{}\n\n{managed}\n", original.trim_end())),
        _ => anyhow::bail!("incomplete managed section"),
    }
}

pub struct Services {
    directory: PathBuf,
    hub: Hub,
    due: BTreeMap<(String, String), Instant>,
    workers: Option<watchers::Workers>,
    published: BTreeSet<String>,
    accepted: BTreeMap<String, String>,
    searches: Searches,
}

impl Services {
    pub fn new(root: &Path, hub: Hub) -> Result<Self> {
        Ok(Self {
            directory: subdir(&state::temporary(root)?, "services")?,
            hub,
            due: BTreeMap::new(),
            workers: None,
            published: BTreeSet::new(),
            accepted: BTreeMap::new(),
            searches: Searches::default(),
        })
    }

    /// Record only the subset actually accepted after any size retries.
    pub fn acknowledge_instructions(&mut self, sent: &Value) -> Result<()> {
        for (bot, content) in sent.as_object().into_iter().flatten() {
            ensure!(content.is_string(), "invalid instruction acknowledgment");
            self.accepted
                .insert(segment(bot)?.to_owned(), hash(string(content)));
        }
        Ok(())
    }

    /// Enable the development executable's fixed watcher scenarios. The
    /// supervisor polls completions independently of the heartbeat.
    pub fn background_watchers(mut self) -> Self {
        self.workers = Some(watchers::Workers::default());
        self
    }

    pub fn watchers_busy(&self) -> bool {
        self.workers.as_ref().is_some_and(watchers::Workers::busy)
    }

    pub async fn watcher_finished(&mut self) {
        if let Some(workers) = &mut self.workers {
            workers.finish_one().await;
        }
    }

    pub fn cancel_watchers(&mut self) {
        if let Some(workers) = &mut self.workers {
            workers.cancel();
        }
    }

    /// Supplied watcher results remain available for deterministic replay.
    /// No repository code is executed.
    pub async fn tick(&mut self, assignments: &Value) -> Result<Value> {
        let mut reports = Vec::new();
        let mut errors = Vec::new();
        let mut sent = Vec::new();
        let mut changed = BTreeMap::new();
        let mut mail = BTreeMap::new();
        let mut mail_bytes = 0;
        let mut bytes = 0;
        let mut pending = false;
        let mut valid = BTreeSet::new();
        let mut programs = BTreeMap::new();
        for row in rows(assignments) {
            let Ok(bot) = segment(string(&row["bot"])) else {
                continue;
            };
            if row["assigned_here"] == false {
                continue;
            }
            let path = row["checkout_id"].as_str().unwrap_or(bot);
            if row["burst_guest"] != true
                && row["repository_present"] != false
                && row["backlog"] == true
                && row["access_refused"] != true
                && row["push_ok"] == true
                && self.published.insert(path.to_owned())
            {
                sent.push(bot);
            }
            let content = match row.get("instructions") {
                Some(Value::String(raw)) => {
                    instructions(raw, config(row)["stateless"] == true).ok()
                }
                Some(Value::Null) => Some(String::new()),
                _ => None,
            };
            if let Some(content) = content.filter(|s| s.len() <= 100_000) {
                let size = serde_json::to_vec(&content)?.len() + bot.len() + 4;
                if row["mail_agent"] == true && mail.len() < 20 && mail_bytes + size <= 600_000 {
                    mail.insert(bot, content.clone());
                    mail_bytes += size;
                }
                if self.accepted.get(bot) != Some(&hash(&content)) {
                    if changed.len() >= 100 || bytes + size > 600_000 {
                        pending = true;
                    } else {
                        bytes += size;
                        changed.insert(bot, content);
                    }
                }
            }
            if !eligible(row) || row["repository_present"] == false {
                continue;
            }
            let specs = declared(row).and_then(|doc| watchers(&doc["watchers"]));
            let Ok(specs) = specs else {
                errors.push(json!({"bot":bot,"error":"invalid watcher declaration"}));
                continue;
            };
            for spec in specs {
                let key = (bot.to_owned(), spec.name.clone());
                let sample = &row["watcher_results"][&spec.name];
                if !sample.is_object() {
                    if self.workers.is_some() && spec.fixture() {
                        programs.insert(key, spec);
                    }
                    continue;
                }
                valid.insert(key.clone());
                let now = Instant::now();
                if self.due.get(&key).is_some_and(|deadline| *deadline > now) {
                    continue;
                }
                self.due
                    .insert(key, now + std::time::Duration::from_secs(spec.every));
                match self.watch(bot, &spec, sample).await {
                    Ok(report) => reports.push(report),
                    Err(_) => errors
                        .push(json!({"bot":bot,"name":spec.name,"error":"watcher report failed"})),
                }
            }
        }
        self.due.retain(|key, _| valid.contains(key));
        if let Some(workers) = &mut self.workers {
            workers.tick(
                &self.directory,
                &self.hub,
                programs,
                !rows(assignments).is_empty(),
            );
        }
        let end = self.searches.observe(assignments);
        let rewrites = if self.workers.is_none() && assignments["inbox_rewrites"] == true {
            drain_rewrites(&self.hub).await?
        } else {
            0
        };
        Ok(
            json!({"watchers":reports,"errors":errors,"backlog":sent,"stop_searches":end,
            "agent_instructions":changed,"mail_agent_instructions":mail,"more":pending,"rewrites":rewrites}),
        )
    }
}
