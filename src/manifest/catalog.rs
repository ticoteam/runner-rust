//! Read harness declarations as data, including install metadata. Reading a
//! declaration never fetches a URL, expands an environment variable or runs a CLI.
use super::{Versions, compatibility::capture};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::LazyLock,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default)]
    pub runtime: String,
    pub executable: String,
    pub providers: Vec<String>,
    #[serde(default)]
    pub catch_all: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub auth: Auth,
    pub login: Option<Login>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub version: Versions,
    #[serde(default)]
    pub update: Update,
    #[serde(default)]
    pub install: Install,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Auth {
    pub methods: Vec<String>,
    pub api_key_env: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Login {
    pub command: Vec<String>,
    pub unified: Vec<String>,
    pub logout: Vec<String>,
    pub terminal: bool,
    pub paste_code: bool,
    pub files: Vec<String>,
    pub seed: Vec<String>,
    pub keychain: Vec<String>,
    pub connect: Vec<String>,
    pub connect_file: String,
    pub connect_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SignInStatus {
    pub check: String,
    pub args: Vec<String>,
    pub field: String,
    pub method_field: String,
    pub ready: String,
    pub not_ready: String,
    pub ready_detail: String,
    pub missing_detail: String,
    pub timeout_s: Option<std::num::NonZeroU64>,
}

impl Default for SignInStatus {
    fn default() -> Self {
        Self {
            check: "none".into(),
            args: vec![],
            field: String::new(),
            method_field: String::new(),
            ready: String::new(),
            not_ready: String::new(),
            ready_detail: String::new(),
            missing_detail: String::new(),
            timeout_s: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Capabilities {
    pub terminal_login: Vec<String>,
    pub api_keys: String,
    pub api_key_login: Vec<String>,
    pub api_key_check: Vec<String>,
    pub api_key_in_turn: bool,
    pub subscription_marker: String,
    pub subscription_profiles: bool,
    pub profile_home: String,
    pub profile_dirs: Vec<String>,
    pub profile_home_overrides: Vec<String>,
    pub weekly_usage: String,
    pub account: String,
    pub tool_events: bool,
    pub skill_events: bool,
    pub mcp_transports: Vec<String>,
    pub mcp_unsupported: String,
    pub resume_after_interrupt: bool,
    pub steer: bool,
    pub persistent_session: bool,
    pub voice_session: bool,
    pub voice_session_runner: String,
    pub goal_runs_across_turns: bool,
    pub serial_cold_start: bool,
    pub one_turn_per_login: bool,
    pub isolated_user: bool,
    pub compaction: bool,
    pub own_compaction: bool,
    pub compaction_events: bool,
    pub resume_command: String,
    pub model_list: String,
    pub model_list_args: Vec<String>,
    pub model_report: String,
    pub readiness: bool,
    pub repo_permission_lint: bool,
    pub repo_commands: bool,
    pub sign_in_status: SignInStatus,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            terminal_login: vec![],
            api_keys: String::new(),
            api_key_login: vec![],
            api_key_check: vec![],
            api_key_in_turn: false,
            subscription_marker: String::new(),
            subscription_profiles: false,
            profile_home: String::new(),
            profile_dirs: vec![],
            profile_home_overrides: vec![],
            weekly_usage: String::new(),
            account: String::new(),
            tool_events: false,
            skill_events: false,
            mcp_transports: vec![],
            mcp_unsupported: String::new(),
            resume_after_interrupt: true,
            steer: false,
            persistent_session: false,
            voice_session: false,
            voice_session_runner: String::new(),
            goal_runs_across_turns: false,
            serial_cold_start: false,
            one_turn_per_login: false,
            isolated_user: false,
            compaction: false,
            own_compaction: false,
            compaction_events: false,
            resume_command: String::new(),
            model_list: String::new(),
            model_list_args: vec![],
            model_report: String::new(),
            readiness: true,
            repo_permission_lint: false,
            repo_commands: false,
            sign_in_status: SignInStatus::default(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Update {
    pub policy: String,
    #[serde(deserialize_with = "pin_text")]
    pub pin: String,
}

impl Default for Update {
    fn default() -> Self {
        Self {
            policy: "latest".into(),
            pin: String::new(),
        }
    }
}

fn pin_text<'de, D: serde::Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    Ok(match toml::Value::deserialize(de)? {
        toml::Value::String(s) => s,
        toml::Value::Integer(i) if i != 0 => i.to_string(),
        toml::Value::Float(f) if f != 0. && f.is_finite() => f.to_string(),
        _ => String::new(),
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Install {
    pub method: String,
    pub package: String,
    pub url: String,
    pub latest_url: Option<String>,
    pub latest_pattern: String,
    pub read_only: bool,
    pub sha256: Option<toml::Value>,
    pub prefix_env: String,
    pub bin: String,
    pub requires: Vec<String>,
    pub shell: Option<String>,
}

fn variable(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn executable(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn relative(path: &str) -> bool {
    !path.contains(['\\', '\0', ':']) && path.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

fn words(values: &[String], field: &str) -> Result<()> {
    ensure!(
        values.iter().all(|v| !v.is_empty() && !v.contains('\0')),
        "invalid {field} entry"
    );
    Ok(())
}

impl Install {
    fn validate(&self) -> Result<()> {
        static PACKAGE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:@[a-z0-9][a-z0-9._-]*/)?[a-zA-Z0-9][a-zA-Z0-9._-]*$").unwrap()
        });
        let https = |url: &str| url.starts_with("https://") && url.len() > 8;
        let digest = |v: &toml::Value| {
            v.as_str().is_some_and(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        };
        match self.method.as_str() {
            "" => (),
            "npm" | "pip" => ensure!(PACKAGE.is_match(&self.package), "invalid install.package"),
            "script" => {
                ensure!(https(&self.url), "invalid install.url");
                ensure!(variable(&self.prefix_env), "invalid install.prefix_env");
                ensure!(relative(&self.bin), "invalid install.bin");
                ensure!(
                    matches!(self.shell.as_deref(), None | Some("bash" | "sh")),
                    "invalid install.shell"
                );
                ensure!(
                    self.requires.iter().all(|s| executable(s)),
                    "invalid install.requires"
                );
                ensure!(
                    self.sha256.as_ref().is_none_or(digest),
                    "invalid install.sha256"
                );
            }
            "binary" => {
                ensure!(https(&self.url), "invalid install.url");
                let sums = self
                    .sha256
                    .as_ref()
                    .and_then(toml::Value::as_table)
                    .context("missing install.sha256")?;
                ensure!(
                    !sums.is_empty() && sums.values().all(digest),
                    "invalid install.sha256"
                );
            }
            _ => bail!("unknown install.method"),
        }
        if let Some(url) = &self.latest_url {
            ensure!(https(url), "invalid install.latest_url");
            capture(&self.latest_pattern).context("invalid install.latest_pattern")?;
        }
        Ok(())
    }
}

impl Capabilities {
    fn validate(&mut self) -> Result<()> {
        for (values, field) in [
            (&self.terminal_login, "terminal_login"),
            (&self.api_key_login, "api_key_login"),
            (&self.api_key_check, "api_key_check"),
            (&self.profile_dirs, "profile_dirs"),
            (&self.profile_home_overrides, "profile_home_overrides"),
            (&self.model_list_args, "model_list_args"),
            (&self.sign_in_status.args, "sign_in_status.args"),
        ] {
            words(values, field)?;
        }
        ensure!(
            matches!(self.api_keys.as_str(), "" | "computer" | "bot"),
            "invalid api_keys"
        );
        ensure!(
            matches!(
                self.weekly_usage.as_str(),
                "" | "refresh" | "manual" | "turns"
            ),
            "invalid weekly_usage"
        );
        ensure!(
            matches!(self.account.as_str(), "" | "app-server" | "status-json"),
            "invalid account"
        );
        ensure!(
            matches!(self.model_list.as_str(), "" | "host" | "command"),
            "invalid model_list"
        );
        ensure!(
            matches!(self.model_report.as_str(), "" | "initialize"),
            "invalid model_report"
        );
        ensure!(
            self.mcp_transports
                .iter()
                .all(|s| matches!(s.as_str(), "http" | "sse")),
            "invalid mcp_transports"
        );
        let status = &mut self.sign_in_status;
        ensure!(
            matches!(
                status.check.as_str(),
                "none" | "json" | "command" | "bot-key"
            ),
            "invalid sign_in_status.check"
        );
        status.ready = status.ready.to_lowercase();
        status.not_ready = status.not_ready.to_lowercase();
        Ok(())
    }
}

impl Auth {
    fn validate(&self, login: Option<&Login>) -> Result<()> {
        let mut interactive = false;
        ensure!(
            self.api_key_env.iter().all(|s| variable(s)),
            "invalid auth.api_key_env"
        );
        for method in &self.methods {
            match method.as_str() {
                "api-key" => ensure!(!self.api_key_env.is_empty(), "missing auth.api_key_env"),
                "subscription" => interactive = true,
                "device-code" => {
                    ensure!(login.is_some(), "device-code needs login.command");
                    interactive = true;
                }
                _ => bail!("unknown auth.methods entry"),
            }
        }
        let Some(login) = login else { return Ok(()) };
        ensure!(
            interactive && !login.command.is_empty(),
            "unexpected or missing login.command"
        );
        for (args, field) in [
            (&login.command, "login.command"),
            (&login.unified, "login.unified"),
            (&login.logout, "login.logout"),
            (&login.keychain, "login.keychain"),
            (&login.connect, "login.connect"),
        ] {
            words(args, field)?;
        }
        ensure!(
            login.files.iter().all(|s| relative(s)),
            "invalid login.files"
        );
        ensure!(
            login.logout.is_empty() || !login.files.is_empty(),
            "login.logout needs login.files"
        );
        ensure!(
            login.seed.iter().all(|p| login.files.contains(p)),
            "login.seed must be in login.files"
        );
        ensure!(
            login.connect.is_empty()
                || (login.connect_token.is_empty() != login.connect_file.is_empty()),
            "login.connect needs one destination"
        );
        ensure!(
            login.connect_file.is_empty() || login.files.contains(&login.connect_file),
            "login.connect_file must be in login.files"
        );
        Ok(())
    }
}

impl Harness {
    pub fn parse(text: &str) -> Result<Self> {
        let raw = toml::from_str::<toml::Value>(text)?;
        let implicit = raw.get("runtime").is_none();
        if let Some(table) = raw.get("install").and_then(toml::Value::as_table)
            && !table.is_empty()
        {
            ensure!(
                table
                    .get("method")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|m| !m.is_empty()),
                "missing install.method"
            );
        }
        let mut spec: Self = raw.try_into()?;
        spec.name = spec.name.trim().to_owned();
        ensure!(
            !spec.name.is_empty() && identifier(&spec.id),
            "invalid harness name or id"
        );
        ensure!(
            matches!(
                spec.host.as_str(),
                "codex" | "claude" | "antigravity" | "pi" | "fake"
            ),
            "unknown host adapter"
        );
        if implicit {
            spec.runtime.clone_from(&spec.host);
        }
        ensure!(identifier(&spec.runtime), "invalid runtime");
        ensure!(executable(&spec.executable), "invalid executable");
        ensure!(
            !spec.providers.is_empty()
                && spec
                    .providers
                    .iter()
                    .all(|p| identifier(p) && p.as_bytes()[0].is_ascii_lowercase()),
            "invalid providers"
        );
        ensure!(
            spec.providers.iter().collect::<BTreeSet<_>>().len() == spec.providers.len(),
            "duplicate provider"
        );
        ensure!(spec.env.keys().all(|key| variable(key)), "invalid env name");
        match spec.update.policy.as_str() {
            "latest" => (),
            "pinned" => {
                let pin = &spec.update.pin;
                ensure!(
                    pin.as_bytes().first().is_some_and(u8::is_ascii_digit)
                        && pin
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b)),
                    "invalid update.pin"
                );
            }
            _ => bail!("invalid update.policy"),
        }
        spec.auth.validate(spec.login.as_ref())?;
        spec.capabilities.validate()?;
        spec.install.validate()?;
        Ok(spec)
    }

    pub fn bin_relative(&self) -> String {
        match self.install.method.as_str() {
            "npm" => format!("node_modules/.bin/{}", self.executable),
            "pip" => format!("venv/bin/{}", self.executable),
            "script" => self.install.bin.clone(),
            _ => format!("bin/{}", self.executable),
        }
    }
}

#[derive(Debug)]
pub struct Catalog(BTreeMap<String, Harness>);

impl Catalog {
    pub fn load(dir: &Path) -> Result<Self> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file = entry.file_name();
            let Some(name) = file.to_str().filter(|s| s.ends_with(".toml")) else {
                continue;
            };
            ensure!(
                entry.file_type()?.is_file(),
                "expected regular harness manifest"
            );
            files.insert(name.to_owned(), fs::read_to_string(entry.path())?);
        }
        Self::parse(files)
    }

    pub fn parse(files: impl IntoIterator<Item = (String, String)>) -> Result<Self> {
        let mut out = BTreeMap::new();
        let mut claims = BTreeSet::new();
        let mut fallback = false;
        for (name, text) in files {
            let spec = Harness::parse(&text).with_context(|| name.clone())?;
            ensure!(
                name.strip_suffix(".toml") == Some(spec.id.as_str()),
                "harness filename must match id"
            );
            for (field, key) in [
                ("host", &spec.host),
                ("runtime", &spec.runtime),
                ("executable", &spec.executable),
            ] {
                ensure!(
                    claims.insert((field, key.clone())),
                    "{field} already claimed"
                );
            }
            ensure!(!fallback || !spec.catch_all, "duplicate catch-all");
            fallback |= spec.catch_all;
            ensure!(
                out.insert(spec.id.clone(), spec).is_none(),
                "duplicate harness id"
            );
        }
        Ok(Self(out))
    }

    pub fn iter(&self) -> impl Iterator<Item = &Harness> {
        self.0.values()
    }

    pub fn runtime(&self, runtime: &str) -> Option<&Harness> {
        self.iter().find(|spec| spec.runtime == runtime)
    }

    pub fn resolve(&self, alias: &str) -> Option<&Harness> {
        self.runtime(alias)
            .or_else(|| self.0.get(alias))
            .or_else(|| {
                self.iter()
                    .find(|spec| spec.host == alias || spec.executable == alias)
            })
    }
}
