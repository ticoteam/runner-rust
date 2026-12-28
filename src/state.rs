use crate::hub::{Hub, segment};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub fn temporary(dir: &Path) -> Result<PathBuf> {
    let root = dir.canonicalize()?;
    let temp = std::env::temp_dir().canonicalize()?;
    ensure!(
        root.is_dir() && root != temp && root.starts_with(temp),
        "use a private temporary directory"
    );
    Ok(root)
}

pub fn write(path: &Path, data: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("missing state parent")?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        !path.is_symlink() && path.is_file(),
        "expected regular test data"
    );
    Ok(serde_json::from_reader(File::open(path)?)?)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub synthetic: bool,
    pub url: String,
    #[serde(default = "capacity")]
    pub capacity: usize,
    #[serde(default)]
    pub screen: bool,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub integrations: Value,
    #[serde(skip)]
    pub path: PathBuf,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Profile {
    pub share_operator: bool,
    #[serde(default)]
    pub runtimes: BTreeMap<String, bool>,
}

fn capacity() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}
impl Config {
    pub fn open(path: &Path) -> Result<Self> {
        let dir = temporary(
            path.parent()
                .context("expected a configuration in a temporary directory")?,
        )?;
        let mut config: Self = read(path)?;
        ensure!(
            config.synthetic && config.capacity > 0,
            "expected a synthetic runner configuration"
        );
        Hub::new(&config.url)?;
        config.path = dir.join(path.file_name().context("missing configuration name")?);
        Ok(config)
    }
    pub fn save(&self) -> Result<()> {
        write(&self.path, self)
    }
    pub fn root(&self) -> &Path {
        self.path.parent().expect("validated configuration")
    }
    pub fn add(&mut self, name: &str, share_operator: bool) -> Result<()> {
        ensure!(
            name.len() <= 80
                && name.split('-').all(|word| !word.is_empty()
                    && word
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())),
            "invalid profile name"
        );
        ensure!(!self.profiles.contains_key(name), "duplicate profile");
        self.profiles.insert(
            name.into(),
            Profile {
                share_operator,
                ..Default::default()
            },
        );
        self.default_profile.get_or_insert(name.into());
        self.save()
    }
    pub fn login(&mut self, name: &str, runtime: &str) -> Result<()> {
        ensure!(
            self.default_profile.as_deref() == Some(name),
            "only the default synthetic profile can sign in"
        );
        let profile = self.profiles.get_mut(name).context("unknown profile")?;
        ensure!(!profile.share_operator, "operator logins are unavailable");
        ensure!(
            matches!(runtime, "codex" | "claude" | "antigravity" | "pi"),
            "unknown runtime"
        );
        profile.runtimes.insert(runtime.into(), true);
        self.save()
    }
    pub fn store(&self) -> Result<Store> {
        let root = self.root().join("runner-state");
        ensure!(!root.is_symlink());
        fs::create_dir_all(&root)?;
        for part in ["pending", "threads", "done", "work"] {
            let dir = root.join(part);
            ensure!(!dir.is_symlink());
            fs::create_dir_all(dir)?;
        }
        Ok(Store(root))
    }
}

#[derive(Clone)]
pub struct Store(pub PathBuf);
impl Store {
    pub fn acquire(&self) -> Result<File> {
        let path = self.0.join("running");
        ensure!(!path.is_symlink());
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        file.try_lock().context("another runner owns this state")?;
        Ok(file)
    }
    pub fn pending(&self, id: &str) -> Result<PathBuf> {
        Ok(self
            .0
            .join("pending")
            .join(format!("{}.json", segment(id)?)))
    }
    pub fn done(&self, id: &str) -> Result<PathBuf> {
        Ok(self.0.join("done").join(format!("{}.json", segment(id)?)))
    }
    pub fn finish(&self, id: &str) -> Result<()> {
        let path = self.pending(id)?;
        fs::rename(&path, self.done(id)?)?;
        #[cfg(unix)]
        for part in ["pending", "done"] {
            File::open(self.0.join(part))?.sync_all()?;
        }
        Ok(())
    }
    pub fn flight(&self, kind: &str, mut row: Value) -> Result<()> {
        let path = self.0.join("flight.ndjson");
        ensure!(!path.is_symlink());
        row["v"] = json!(1);
        row["ts"] = json!(chrono::Utc::now().timestamp_millis() as f64 / 1000.0);
        row["kind"] = json!(kind);
        let mut out = OpenOptions::new().create(true).append(true).open(path)?;
        out.write_all(format!("{row}\n").as_bytes())?;
        Ok(())
    }
}
pub fn session(attempt: &Value, config: &Value) -> String {
    let scope = json!([
        attempt["bot"],
        attempt["lane"],
        attempt["conversation"]["id"],
        attempt["task"]["id"],
        attempt["bot_session_epoch"],
        attempt["session_epoch"],
        attempt["session_fence"],
        config["runtime"],
        config["model"],
        config["profile"],
        config["source"],config["subscription"],attempt["subscriptions"],config["reasoning_effort"],config["synthetic_case"],
        attempt["principal"]
    ]);
    format!("{:x}", Sha256::digest(scope.to_string()))
}
pub fn summary(dir: &Path, since: &str) -> Result<Value> {
    let (number, unit) = since
        .split_at_checked(since.len().saturating_sub(1))
        .context("invalid duration")?;
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => anyhow::bail!("invalid time unit"),
    };
    let seconds = number
        .parse::<u64>()?
        .checked_mul(factor)
        .context("duration overflow")?;
    let start = chrono::Utc::now().timestamp() as f64 - seconds as f64;
    let path = temporary(dir)?.join("flight.ndjson");
    ensure!(!path.is_symlink());
    let mut rows = Vec::new();
    if path.exists() {
        for line in fs::read_to_string(path)?.lines() {
            if let Ok(row) = serde_json::from_str::<Value>(line)
                && row["ts"].as_f64().is_some_and(|ts| ts >= start)
                && matches!(
                    row["kind"].as_str(),
                    Some("runner.turn" | "runner.git" | "runner.heartbeat" | "runner.process")
                )
            {
                rows.push(row);
            }
        }
    }
    rows.sort_by_key(|v| {
        std::cmp::Reverse(
            v["total_ms"]
                .as_u64()
                .or_else(|| v["ms"].as_u64())
                .unwrap_or_default(),
        )
    });
    Ok(json!({"since":since,"records":rows}))
}
