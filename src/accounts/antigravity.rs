//! Closed fixture for Antigravity plans. Only empty fixture markers are
//! staged. A plan never discovers an executable or reads an operator home.
use crate::{
    isolation,
    providers::{Adapter, Effect},
    state::{Config, Store},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

pub fn enabled(config: &Config) -> bool {
    config.synthetic
        && config.integrations["profile_logins"] == true
        && config.integrations["antigravity_plan"] == true
        && !config.integrations["accounts"]["disabled"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|name| name == "antigravity"))
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Slot {
    #[default]
    Unified,
    Legacy,
}

impl Slot {
    fn name(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::Legacy => "legacy",
        }
    }
}

const SLOT: &str = "TICO_FIXTURE_AGY_SLOT";
const PROBE: &str = "TICO_FIXTURE_AGY_CHECK";

pub(crate) struct Home {
    pub(crate) slot: Slot,
    scratch: isolation::Lease,
    directory: PathBuf,
}

impl Home {
    pub(crate) fn new(store: &Store, slot: Slot) -> Result<Self> {
        let scratch = isolation::Lease::scratch(store)?;
        let directory = scratch.dir.path().join("plan");
        fs::create_dir(&directory)?;
        fs::File::create_new(directory.join(slot.name()))?;
        if slot == Slot::Unified {
            fs::File::create_new(directory.join("selected"))?;
        }
        Ok(Self {
            slot,
            scratch,
            directory,
        })
    }

    fn valid(&self) -> bool {
        let empty = |name| {
            fs::symlink_metadata(self.directory.join(name))
                .is_ok_and(|m| m.is_file() && m.len() == 0)
        };
        self.directory.symlink_metadata().is_ok_and(|m| m.is_dir())
            && empty(self.slot.name())
            && (self.slot != Slot::Unified || empty("selected"))
    }

    pub(crate) fn adapter(&self, mut settings: Value, cwd: &Path) -> Result<Adapter> {
        settings["auth_method"] = json!("oauth-personal");
        settings["home"] = json!(self.directory);
        settings["cwd"] = json!(cwd);
        Adapter::new("antigravity", settings)
    }

    pub(crate) fn configure(&self, cmd: &mut Command) -> Result<()> {
        ensure!(self.valid(), "missing plan fixture");
        cmd.env("HOME", &self.directory)
            .env("USERPROFILE", &self.directory)
            .env("TMPDIR", &self.directory)
            .env("GEMINI_HOME", &self.directory)
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
            .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
            .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0")
            .env(SLOT, self.slot.name());
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scenario {
    #[default]
    Unified,
    UnsupportedBeforeLink,
    UnsupportedAfterLink,
    MissingSlot,
    Refused,
    EmptyModels,
    WrongId,
}

pub(crate) async fn connect(config: &Config, scenario: Scenario) -> Result<()> {
    ensure!(enabled(config), "plan fixture disabled");
    // Only a syntax refusal before any link can take the legacy path.
    let slot = match scenario {
        Scenario::UnsupportedBeforeLink => Slot::Legacy,
        Scenario::UnsupportedAfterLink => anyhow::bail!("plan login failed"),
        _ => Slot::Unified,
    };
    let home = Home::new(&config.store()?, slot)?;
    let cwd = home.scratch.dir.path().join("check");
    fs::create_dir(&cwd)?;
    let mut adapter = home.adapter(json!({}), &cwd)?;
    let mut cmd = Command::new(env::current_exe()?);
    cmd.args(["__synthetic", "antigravity", "check"])
        .args(adapter.args())
        .env_clear()
        .env(PROBE, serde_json::to_string(&scenario)?)
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    home.configure(&mut cmd)?;
    let mut child = cmd.spawn()?;
    let exchange = async {
        let mut input = child.stdin.take().context("missing ACP input")?;
        let output = child.stdout.take().context("missing ACP output")?;
        let mut lines = BufReader::new(output.take(16 * 1024)).lines();
        let mut effects = adapter.begin("");
        for method in ["initialize", "authenticate", "session/new"] {
            let request = effects
                .iter()
                .find_map(|effect| match effect {
                    Effect::Write(v) if v["method"] == method => Some(v),
                    _ => None,
                })
                .context("incorrect ACP sequence")?;
            input.write_all(format!("{request}\n").as_bytes()).await?;
            let response = loop {
                let line = lines.next_line().await?.context("incomplete ACP check")?;
                let frame: Value = serde_json::from_str(&line)?;
                if frame.get("method").is_none() && frame["id"] == request["id"] {
                    break frame;
                }
            };
            ensure!(
                response.get("error").is_none() && response["result"].is_object(),
                "ACP check refused"
            );
            if method == "session/new" {
                // Stop before the turn adapter would issue a prompt.
                ensure!(offers_model(&response["result"]), "no ACP models");
                break;
            }
            effects = adapter.receive(response);
        }
        drop(input);
        ensure!(child.wait().await?.success(), "ACP fixture failed");
        Ok::<(), anyhow::Error>(())
    };
    timeout(Duration::from_secs(1), exchange).await??;
    if scenario == Scenario::MissingSlot {
        fs::remove_file(home.directory.join(slot.name()))?;
    }
    ensure!(home.valid(), "plan fixture lost");
    Ok(())
}

fn offers_model(session: &Value) -> bool {
    let menu = session["configOptions"].as_array().and_then(|list| {
        list.iter()
            .find(|o| o["type"] == "select" && o["id"] == "model")
    });
    if let Some(menu) = menu {
        return menu["options"].as_array().is_some_and(|items| {
            items.iter().any(|item| match item["options"].as_array() {
                Some(group) => group.iter().any(|choice| choice["value"].is_string()),
                None => item["value"].is_string(),
            })
        });
    }
    session["models"]["availableModels"]
        .as_array()
        .is_some_and(|models| !models.is_empty())
}

// The fixed child only compares its own launch arguments and synthetic
// environment. No CLI argument is interpreted as a file or an executable.
pub(crate) fn child_slot(case: &str) -> Result<bool> {
    let slot = env::var(SLOT).ok();
    if let Some(expected) = case.strip_prefix("verify-plan-") {
        ensure!(slot.as_deref() == Some(expected), "wrong fixture slot");
    }
    let Some(slot) = slot else {
        return Ok(false);
    };
    let home = env::var("GEMINI_HOME")?;
    ensure!(
        matches!(slot.as_str(), "legacy" | "unified")
            && env::var("HOME")? == home
            && env::var("AGY_CLI_DISABLE_AUTO_UPDATE")? == "true"
            && env::var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")? == "1"
            && env::var("AGY_ACP_FORCE_FILE_STORAGE")? == "1"
            && env::var("SSH_CONNECTION")? == "127.0.0.1 0 127.0.0.1 0"
            && env::args().skip(4).eq([
                "acp",
                "--gemini-dir",
                home.as_str(),
                "--app-data-dir",
                "antigravity-cli"
            ]),
        "invalid plan environment"
    );
    Ok(true)
}

pub(crate) fn check_child() -> Result<()> {
    use std::io::{BufRead, Write};
    let scenario: Scenario = serde_json::from_str(&env::var(PROBE)?)?;
    let legacy = scenario == Scenario::UnsupportedBeforeLink;
    ensure!(legacy == (env::var(SLOT)? == "legacy"), "wrong slot");
    let mut input = std::io::stdin().lock().lines();
    let mut output = std::io::stdout().lock();
    for (id, method) in [(1, "initialize"), (2, "authenticate"), (3, "session/new")] {
        let frame: Value = serde_json::from_str(&input.next().context("missing ACP request")??)?;
        let params = &frame["params"];
        ensure!(
            frame["jsonrpc"] == "2.0" && frame["id"] == id && frame["method"] == method,
            "unexpected ACP request"
        );
        let result = match method {
            "initialize" => {
                ensure!(
                    params["protocolVersion"] == 1
                        && params["clientCapabilities"]["terminal"] == false
                        && params["clientCapabilities"]["fs"]
                            == json!({"readTextFile":false,"writeTextFile":false})
                );
                json!({"protocolVersion":1})
            }
            "authenticate" => {
                ensure!(params == &json!({"methodId":"oauth-personal"}));
                if scenario == Scenario::Refused {
                    writeln!(output, "{}", json!({"id":id,"error":{"code":-32000}}))?;
                    return Ok(());
                }
                json!({})
            }
            _ => {
                ensure!(params == &json!({"cwd":env::current_dir()?,"mcpServers":[]}));
                let mut session = json!({"sessionId":"check"});
                if legacy || scenario == Scenario::EmptyModels {
                    session["models"] = json!({"availableModels":[{"modelId":"fixture"}]});
                }
                if !legacy {
                    let items = if scenario == Scenario::EmptyModels {
                        json!([])
                    } else {
                        json!([{"group":"fixture","options":[{"value":"fixture"}]}])
                    };
                    session["configOptions"] = json!([
                        {"type":"select","id":"model","options":items}
                    ]);
                }
                session
            }
        };
        let reply_id = if scenario == Scenario::WrongId && id == 3 {
            4
        } else {
            id
        };
        let reply = json!({"jsonrpc":"2.0","id":reply_id,"result":result});
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
    Ok(())
}
