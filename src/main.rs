//! Development control surface. Never discover existing installations.
mod diagnostics;

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use runner_rust::{
    faults::Faults,
    hub::{Refusal, segment},
    state::Config,
    supervisor, synthetic,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    process::ExitCode,
};

const BUILD_ID: &str = match option_env!("BUILD_REVISION") {
    Some(revision) => revision,
    None => "development",
};

#[derive(Parser)]
#[command(
    name = "tico-runner",
    version = "0.5.4",
    about = "Development runner for loopback fixtures and synthetic processes"
)]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Parse the registration interface. Enrollment is disabled in this build.
    Enroll {
        #[arg(long)]
        url: String,
        #[arg(long)]
        code_file: PathBuf,
        #[arg(long)]
        label: String,
        #[arg(long)]
        projects: PathBuf,
        #[arg(long, default_value = "")]
        environment: String,
    },
    /// Run until interrupted or until the synthetic hub is idle.
    Run {
        #[arg(long)]
        once: bool,
    },
    /// Read the assignments and eligible bots from the loopback hub.
    Status,
    /// Check synthetic repositories and runtime readiness without starting a turn.
    Doctor,
    Adopt {
        #[arg(long)]
        team: Option<String>,
        #[arg(long)]
        bot: Vec<String>,
        /// Print the assigned names as JSON.
        #[arg(long)]
        json: bool,
    },
    Profile {
        #[command(subcommand)]
        action: Profile,
    },
    Flight {
        #[command(subcommand)]
        action: Flight,
    },
    Screen {
        #[command(subcommand)]
        action: Screen,
    },
    GitCredential {
        #[arg(long)]
        socket: Option<String>,
        #[arg(long)]
        bot: Option<String>,
        action: Option<String>,
    },
    /// Manage a task checkout in a private fixture and print one JSON result.
    Worktree {
        #[command(subcommand)]
        action: Tree,
    },
}
#[derive(Subcommand)]
enum Profile {
    Add {
        name: String,
        #[arg(long)]
        share_operator: bool,
    },
    List,
    Login {
        name: String,
        runtime: String,
    },
}
#[derive(Subcommand)]
enum Flight {
    Summary {
        #[arg(long, default_value = "1h")]
        since: String,
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Print recent records as JSON, sorted by elapsed time.
        #[arg(long)]
        json: bool,
    },
}
#[derive(Subcommand, Clone, Copy)]
enum Screen {
    On,
    Off,
    Status,
}
#[derive(Subcommand)]
enum Tree {
    /// Create a task checkout or verify its existing registration.
    Add {
        repo: String,
        #[arg(long)]
        task: Option<String>,
    },
    /// Register a linked checkout in the fixture workspace.
    Attach {
        path: String,
        #[arg(long)]
        task: Option<String>,
    },
    /// Retry an unfinished synthetic setup.
    Setup {
        repo: String,
        #[arg(long)]
        task: Option<String>,
    },
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().collect();
    if args
        .first()
        .and_then(|s| Path::new(s).file_stem())
        .is_some_and(|name| name == "gh")
    {
        return match gh(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => {
                eprintln!("tico-runner: no matching synthetic gh fixture");
                ExitCode::FAILURE
            }
        };
    }
    let result = match args.get(1).map(String::as_str) {
        Some("--build-id") => {
            println!("{BUILD_ID}");
            Ok(true)
        }
        Some("--release") => {
            println!("dev");
            Ok(true)
        }
        Some("__inbox") if args.len() == 2 => return runner_rust::services::inbox::child(),
        Some("__watcher") if args.len() == 2 => return runner_rust::services::watcher_child(),
        Some("__synthetic") if args.len() >= 4 => {
            synthetic::child(&args[2], &args[3]).map(|()| true)
        }
        _ => execute(Cli::parse()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            if e.chain().any(|cause| cause.is::<tokio::task::JoinError>()) {
                eprintln!("tico-runner: worker stopped unexpectedly");
            } else {
                eprintln!("tico-runner: {e}");
            }
            if e.is::<Refusal>() {
                ExitCode::FAILURE
            } else {
                ExitCode::from(2)
            }
        }
    }
}

fn execute(cli: Cli) -> Result<bool> {
    if let Action::GitCredential {
        socket,
        bot,
        action,
    } = &cli.command
    {
        if action.as_deref().is_none_or(|a| a == "get")
            && let Some(path) = cli.config.as_deref()
        {
            git_get(path, socket.as_deref(), bot.as_deref())?;
        }
        return Ok(true);
    }
    let mut runtime = if matches!(cli.command, Action::Run { .. }) {
        tokio::runtime::Builder::new_multi_thread()
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    runtime.enable_all().build()?.block_on(dispatch(cli))
}

#[cfg(unix)]
fn stops() -> std::io::Result<impl futures_util::Stream<Item = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let listeners = (
        signal(SignalKind::terminate())?,
        signal(SignalKind::interrupt())?,
    );
    Ok(futures_util::stream::unfold(
        listeners,
        |(mut term, mut interrupt)| async move {
            tokio::select! {
                _ = term.recv() => (),
                _ = interrupt.recv() => (),
            }
            Some(((), (term, interrupt)))
        },
    ))
}

#[cfg(not(unix))]
fn stops() -> std::io::Result<impl futures_util::Stream<Item = ()>> {
    Ok(futures_util::stream::unfold((), |_| async {
        tokio::signal::ctrl_c().await.ok().map(|()| ((), ()))
    }))
}

async fn dispatch(cli: Cli) -> Result<bool> {
    match &cli.command {
        Action::Enroll { .. } => bail!("enrollment disabled in the development runner"),
        Action::Worktree { action } => {
            return Ok(diagnostics::worktree(cli.config.as_deref(), action).await);
        }
        Action::Flight {
            action: Flight::Summary { since, dir, json },
        } => {
            let dir = match dir {
                Some(dir) => dir.clone(),
                None => Config::open(cli.config.as_deref().context("supply --config or --dir")?)?
                    .root()
                    .join("runner-state"),
            };
            diagnostics::flight(&dir, since, *json)?;
            return Ok(true);
        }
        _ => (),
    }
    let mut cfg = Config::open(
        cli.config
            .as_deref()
            .context("supply --config for a synthetic hub")?,
    )?;
    let hub = diagnostics::CommandHub::new(&cfg.url, 1)?;
    let mut success = true;
    let result = match cli.command {
        Action::Run { once } => {
            // This process runs exactly one synthetic supervisor. The default
            // hook would print the payload, source path and possibly a trace.
            let faults = Faults::default();
            let recorder = faults.clone();
            std::panic::set_hook(Box::new(move |info| recorder.capture(info)));
            let fixture = &cfg.integrations["faults"];
            if cfg!(panic = "unwind")
                && fixture["synthetic"] == true
                && fixture["panic_before_maintenance"] == true
            {
                for _ in 0..2 {
                    let _ = std::panic::catch_unwind(|| panic!("synthetic panic payload"));
                }
            }
            supervisor::run_with_stops(cfg, once, stops()?, faults).await?;
            return Ok(true);
        }
        Action::Doctor => {
            let (report, ready) = diagnostics::doctor(&cfg, &hub).await?;
            success = ready;
            report
        }
        Action::Status => json!({
            "runner_id":diagnostics::runner_id(&cfg)?,
            "assignments":hub.get("runners/assignments").await?,
            "eligible":hub.get("runners/eligible").await?
        }),
        Action::Adopt { team, bot, json } => {
            let assigned = diagnostics::adopt(&cfg, &hub, team.as_deref(), &bot).await?;
            if !json {
                for name in assigned {
                    println!("Assigned {name} to this machine");
                }
                return Ok(true);
            }
            json!({"assigned":assigned})
        }
        Action::Profile { action } => profile(&mut cfg, action)?,
        Action::Screen { action } => {
            if !matches!(action, Screen::Status) {
                cfg.screen = matches!(action, Screen::On);
                cfg.save()?;
            }
            let mut report = json!({"screen":if cfg.screen{"on"}else{"off"},"set_by":"runner config","synthetic":true});
            if cfg.screen {
                report["available"] = json!(true);
            }
            report
        }
        Action::Worktree { .. }
        | Action::Flight { .. }
        | Action::Enroll { .. }
        | Action::GitCredential { .. } => {
            unreachable!()
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(success)
}

fn profile(cfg: &mut Config, action: Profile) -> Result<Value> {
    let mut result = match action {
        Profile::Add {
            name,
            share_operator,
        } => {
            cfg.add(&name, share_operator)?;
            json!({"profile":name, "dir":format!("profiles/{name}"), "share_operator":share_operator})
        }
        Profile::Login { name, runtime } => {
            ensure!(cfg.profiles.contains_key(&name), "unknown profile");
            cfg.login(&name, &runtime)?;
            json!({"profile":name, "runtime":runtime, "signed_in":true})
        }
        Profile::List => {
            let mut profiles = serde_json::to_value(&cfg.profiles)?;
            for name in cfg.profiles.keys() {
                segment(name)?;
                profiles[name]["dir"] = json!(runner_rust::profiles::folder(cfg, name));
            }
            json!({"profiles":profiles})
        }
    };
    result["default_profile"] = json!(cfg.default_profile.as_deref().unwrap_or_default());
    result["synthetic"] = json!(true);
    Ok(result)
}

// The helper reads an allowlist of fixture names. No Git configuration,
// sockets, provider credentials or external commands participate.
fn git_fixture(config: &Config) -> Result<&Value> {
    let fixture = &config.integrations["git_helper"];
    ensure!(
        fixture["synthetic"] == true,
        "missing synthetic Git fixture"
    );
    Ok(fixture)
}

fn repository(value: &str) -> Option<String> {
    let path = value.trim().to_ascii_lowercase();
    let path = [
        "https://github.com/",
        "git@github.com:",
        "https://github.test/",
    ]
    .iter()
    .find_map(|prefix| path.strip_prefix(prefix))
    .unwrap_or(&path);
    let mut parts = path.trim_matches('/').split('/');
    let owner = segment(parts.next()?).ok()?;
    let name = parts.next()?;
    let name = segment(name.strip_suffix(".git").unwrap_or(name)).ok()?;
    Some(format!("{owner}/{name}"))
}

fn allows(fixture: &Value, repo: &str) -> bool {
    fixture["repositories"].as_array().is_some_and(|repos| {
        repos
            .iter()
            .any(|r| r.as_str().is_some_and(|s| s.eq_ignore_ascii_case(repo)))
    })
}

fn git_get(path: &Path, socket: Option<&str>, bot: Option<&str>) -> Result<()> {
    let config = Config::open(path)?;
    let fixture = git_fixture(&config)?;
    let mut input = io::stdin().lock().take(4097);
    let mut line = String::new();
    let mut fields = std::collections::BTreeMap::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        ensure!(input.limit() > 0, "oversized helper request");
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((key @ ("host" | "protocol" | "path"), value)) = line.split_once('=') {
            ensure!(
                fields.insert(key.to_owned(), value.to_owned()).is_none(),
                "duplicate helper field"
            );
        }
    }
    let field = |key: &str| fields.get(key).map(String::as_str);
    if !matches!(field("host"), Some("github.test" | "github.com"))
        || field("protocol").is_some_and(|p| p != "https")
    {
        return Ok(());
    }
    let requested = field("path").or_else(|| fixture["default_repo"].as_str());
    if requested
        .and_then(repository)
        .is_some_and(|repo| allows(fixture, &repo))
        && socket.is_none_or(|s| s == "synthetic")
        && bot.is_none_or(|name| fixture["bot"] == name)
    {
        println!("username=x-access-token\npassword=synthetic-placeholder");
    } else {
        println!("quit=true");
        eprintln!("tico-runner: repository unavailable in this synthetic fixture");
    }
    Ok(())
}

fn gh_repository(args: &[String], fallback: Option<&str>) -> Option<String> {
    let mut values = args.iter().map(String::as_str);
    let mut words = Vec::new();
    while let Some(arg) = values.next() {
        match arg {
            "-R" | "--repo" => return repository(values.next()?),
            "--body" | "-b" | "--title" | "-t" | "--body-file" | "-F" | "--field" | "-f"
            | "--raw-field" | "--header" | "-H" | "--comment" | "--notes" | "-m" | "--message"
            | "--jq" | "-q" | "--search" | "--template" => {
                values.next()?;
            }
            _ => {
                if let Some(value) = arg
                    .strip_prefix("--repo=")
                    .or_else(|| arg.strip_prefix("-R"))
                {
                    return repository(value);
                }
                if !arg.starts_with('-') {
                    words.push(arg);
                }
            }
        }
    }
    for word in &words {
        if word.starts_with("https://github.com/") || word.starts_with("https://github.test/") {
            return repository(word);
        }
        if let Some(repo) = word.trim_start_matches('/').strip_prefix("repos/") {
            return repository(repo);
        }
    }
    if let ["repo", "view" | "clone" | "fork", name, ..] = words.as_slice() {
        return repository(name);
    }
    fallback.and_then(repository)
}

fn gh(args: &[String]) -> Result<()> {
    let [flag, path, rest @ ..] = args else {
        bail!("missing synthetic fixture");
    };
    ensure!(flag == "--config" && !rest.is_empty());
    let cfg = Config::open(Path::new(path))?;
    let fixture = git_fixture(&cfg)?;
    let repo = gh_repository(rest, fixture["default_repo"].as_str()).context("no repository")?;
    ensure!(allows(fixture, &repo));
    println!("{}", json!({"synthetic":true, "repository":repo}));
    Ok(())
}
