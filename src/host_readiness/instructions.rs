//! Bounded instruction maps. Mail is a snapshot, agent files are deltas that
//! become current only when the hub accepts the heartbeat carrying them.
use super::checkout::{Place, instruction_file};
use anyhow::Result;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub const AGENT_ENTRIES: usize = 100;
pub const MAIL_ENTRIES: usize = 20;
pub const MAIL_BYTES: usize = 600_000;
pub const FILE_BYTES: u64 = 100_000;
/// Leaves room below the hub's 2,000,000-byte request limit.
pub const BODY_BYTES: usize = 1_800_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Missing,
    File { modified: SystemTime, bytes: u64 },
}

type Versions = BTreeMap<String, Version>;

/// Serialized key and value, plus a colon and a comma.
fn entry_bytes(bot: &str, content: &Value) -> usize {
    json!(bot).to_string().len() + content.to_string().len() + 2
}

struct Candidate {
    place: Place,
    version: Version,
    path: Option<PathBuf>,
}

impl Candidate {
    /// None means there is nothing trustworthy to say this time.
    fn new(place: Place, accepted: &Versions) -> Option<Self> {
        if !place.owns_file || (!place.present && !accepted.contains_key(&place.bot)) {
            return None;
        }
        let path = place
            .present
            .then(|| instruction_file(&place.directory))
            .flatten();
        let mut candidate = Self {
            place,
            version: Version::Missing,
            path: None,
        };
        if let Some(path) = path {
            let meta = path.symlink_metadata().ok()?;
            if meta.is_file() {
                if meta.len() > FILE_BYTES {
                    return None;
                }
                candidate.version = Version::File {
                    modified: meta.modified().ok()?,
                    bytes: meta.len(),
                };
                candidate.path = Some(path);
            }
        }
        Some(candidate)
    }

    /// The version was taken first, so a later write causes another delivery.
    fn content(&self) -> Option<Value> {
        match &self.path {
            None => Some(json!("")),
            Some(path) => read(path).ok().flatten().map(Value::String),
        }
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let mut bytes = Vec::new();
    options
        .open(path)?
        .take(FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).is_ok_and(|n| n <= FILE_BYTES) {
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    } else {
        Ok(None)
    }
}

struct Selection {
    agents: Map<String, Value>,
    mail: Map<String, Value>,
    versions: Versions,
    more: bool,
    omitted: Vec<String>,
}

/// `agents` and `mail` arrive with the entries composed from fixture text.
fn select(
    places: Vec<Place>,
    accepted: &Versions,
    mut agents: Map<String, Value>,
    mut mail: Map<String, Value>,
    fixed: usize,
) -> Selection {
    let candidates: Vec<_> = places
        .into_iter()
        .filter_map(|place| Candidate::new(place, accepted))
        .collect();
    let mut omitted = Vec::new();
    let mut mail_bytes: usize = mail.iter().map(|(bot, text)| entry_bytes(bot, text)).sum();
    for candidate in candidates.iter().filter(|c| c.place.mail) {
        let Some(content) = candidate.content() else {
            continue;
        };
        let bot = &candidate.place.bot;
        let size = entry_bytes(bot, &content);
        if mail.len() >= MAIL_ENTRIES || mail_bytes + size > MAIL_BYTES {
            omitted.push(bot.clone());
        } else {
            mail_bytes += size;
            mail.insert(bot.clone(), content);
        }
    }

    // Everything else in the body, including mail, has priority over deltas.
    let mut room = BODY_BYTES.saturating_sub(fixed + mail_bytes);
    let mut more = false;
    let mut kept = 0;
    agents.retain(|bot, content| {
        let size = entry_bytes(bot, content);
        let fits = kept < AGENT_ENTRIES && size <= room;
        if fits {
            kept += 1;
            room -= size;
        } else {
            more = true;
        }
        fits
    });
    let mut versions = Versions::new();
    for candidate in candidates {
        let bot = &candidate.place.bot;
        if accepted.get(bot) == Some(&candidate.version) {
            continue;
        }
        if agents.len() >= AGENT_ENTRIES {
            more = true;
            break;
        }
        let Some(content) = mail.get(bot).cloned().or_else(|| candidate.content()) else {
            continue;
        };
        let size = entry_bytes(bot, &content);
        if size > room {
            more = true;
            continue;
        }
        room -= size;
        agents.insert(bot.clone(), content);
        versions.insert(bot.clone(), candidate.version);
    }
    Selection {
        agents,
        mail,
        versions,
        more,
        omitted,
    }
}

fn detach(body: &mut Value, field: &str) -> Map<String, Value> {
    match std::mem::replace(&mut body[field], json!({})) {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[derive(Default)]
pub(super) struct Ledger {
    accepted: Versions,
    offered: Versions,
    announced: bool,
}

impl Ledger {
    /// Returns whether a changed file waits, and the first mail omission.
    pub async fn fill(
        &mut self,
        places: Vec<Place>,
        body: &mut Value,
    ) -> Result<(bool, Vec<String>)> {
        self.offered.clear();
        let agents = detach(body, "agent_instructions");
        let mail = detach(body, "mail_agent_instructions");
        let fixed = serde_json::to_vec(body)?.len();
        let accepted = self.accepted.clone();
        let chosen =
            tokio::task::spawn_blocking(move || select(places, &accepted, agents, mail, fixed))
                .await?;
        body["agent_instructions"] = Value::Object(chosen.agents);
        body["mail_agent_instructions"] = Value::Object(chosen.mail);
        self.offered = chosen.versions;
        let omitted = if self.announced {
            Vec::new()
        } else {
            chosen.omitted
        };
        self.announced |= !omitted.is_empty();
        Ok((chosen.more, omitted))
    }

    pub fn acknowledge(&mut self, sent: &Value) {
        for (bot, version) in std::mem::take(&mut self.offered) {
            if sent[&bot].is_string() {
                self.accepted.insert(bot, version);
            }
        }
    }
}
