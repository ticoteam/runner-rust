//! Read-only observations of managed base checkouts below the private store.
//! Only an explicit call to the migration child changes a checkout.
use crate::{hub::segment, jobs::folder, state};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

mod migration;
pub use migration::{MIGRATION_SUBJECT, Migration, migrate, publish};

const GIT_LIMIT: Duration = Duration::from_secs(5);

pub(super) struct Place {
    pub bot: String,
    pub directory: PathBuf,
    /// The base is created on first use. Its absence at startup is not a deletion.
    pub present: bool,
    pub mail: bool,
    /// Assignments with an `instructions` value are reported by Services.
    pub owns_file: bool,
    /// An explicit synthetic revision or publication observation stands.
    observe: bool,
}

fn real_directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

/// The current name wins. A link counts as present, but its text is never read.
pub(super) fn instruction_file(directory: &Path) -> Option<PathBuf> {
    ["AGENTS.md", "AGENT.md"]
        .map(|name| directory.join(name))
        .into_iter()
        .find(|path| path.is_file())
}

pub(super) fn places(store: &Path, assignments: &Value) -> Result<Vec<Place>> {
    let mut root = state::temporary(store)?;
    let mut managed = true;
    for part in ["jobs", "workspace", "repos"] {
        root.push(part);
        managed &= real_directory(&root);
    }
    let rows = assignments.get("assignments").unwrap_or(assignments);
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for row in rows.as_array().into_iter().flatten() {
        if row["assigned_here"] == false || row["burst_guest"] == true {
            continue;
        }
        let Some(Ok(bot)) = row["bot"].as_str().map(segment) else {
            continue;
        };
        let Some(Ok(slug)) = row["config"]["repo"]
            .as_str()
            .map(|name| folder(&name.to_ascii_lowercase()))
        else {
            continue;
        };
        if !seen.insert(bot) {
            continue;
        }
        let directory = root.join(slug);
        found.push(Place {
            bot: bot.to_owned(),
            present: managed && real_directory(&directory),
            directory,
            mail: row["mail_agent"] == true,
            owns_file: row.get("instructions").is_none(),
            observe: row["repository_revision"].is_null() && row["published"].is_null(),
        });
    }
    Ok(found)
}

#[derive(Clone)]
struct Head {
    commit: String,
    tracked: bool,
}

/// Git below one disposable checkout, without the user's settings or a prompt.
/// The file protocol is the only transport.
fn git_command(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("HOME", directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env(
            "GIT_CEILING_DIRECTORIES",
            directory.parent().unwrap_or(directory),
        )
        .args(["-c", "core.fsmonitor=false"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

/// One process answers both questions. HEAD resolves on the first line even
/// when the command then fails because the branch tracks nothing.
async fn head(directory: &Path) -> Option<Head> {
    if instruction_file(directory).is_none() || !real_directory(&directory.join(".git")) {
        return None;
    }
    let mut command = git_command(directory);
    command.args(["rev-parse", "HEAD", "--abbrev-ref", "@{upstream}"]);
    let output = timeout(GIT_LIMIT, command.output()).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let first = text.lines().next().unwrap_or_default();
    let full = matches!(first.len(), 40 | 64) && first.bytes().all(|b| b.is_ascii_hexdigit());
    Some(Head {
        commit: if full {
            first.to_owned()
        } else {
            String::new()
        },
        tracked: output.status.success(),
    })
}

/// Fill rows that already exist. This never adds a bot or claims presence.
pub(super) async fn revisions(places: &[Place], body: &mut Value) {
    let Some(rows) = body
        .pointer_mut("/readiness/bots")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let mut known: BTreeMap<&Path, Option<Head>> = BTreeMap::new();
    for place in places.iter().filter(|p| p.present && p.observe) {
        let Some(row) = rows.get_mut(&place.bot) else {
            continue;
        };
        if row["repository_present"] != true {
            continue;
        }
        let path = place.directory.as_path();
        let observed = match known.get(path) {
            Some(earlier) => earlier.clone(),
            None => {
                let fresh = head(path).await;
                known.insert(path, fresh.clone());
                fresh
            }
        };
        if let Some(observed) = observed {
            row["repository_revision"] = json!(observed.commit);
            row["published"] = json!(observed.tracked);
        }
    }
}
