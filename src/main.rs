//! Development control surface. Never discover existing installations.
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use runner_rust::{
    hub::Hub,
    jobs::Jobs,
    services,
    state::{self, Config},
    supervisor, synthetic,
};
use serde_json::json;
use std::{path::PathBuf, process::ExitCode};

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
    Status,
    Doctor,
    Adopt {
        #[arg(long)]
        team: Option<String>,
        #[arg(long)]
        bot: Vec<String>,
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
        action: Screen,
    },
    GitCredential {
        #[arg(long)]
        socket: Option<String>,
        #[arg(long)]
        bot: Option<String>,
        action: Option<String>,
    },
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
    },
}
#[derive(ValueEnum, Clone, Copy)]
enum Screen {
    On,
    Off,
    Status,
}
#[derive(Subcommand)]
enum Tree {
    Add {
        repo: String,
        #[arg(long)]
        task: Option<String>,
    },
    Attach {
        path: String,
        #[arg(long)]
        task: Option<String>,
    },
    Setup {
        repo: String,
        #[arg(long)]
        task: Option<String>,
    },
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("--build-id") => {
            println!("{}", option_env!("BUILD_REVISION").unwrap_or("development"));
            Ok(true)
        }
        Some("--release") => {
            println!("dev");
            Ok(true)
        }
        Some("__synthetic") if args.len() >= 4 => {
            synthetic::child(&args[2], &args[3]).map(|()| true)
        }
        _ => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(dispatch(Cli::parse()))),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("tico-runner: {e}");
            ExitCode::from(2)
        }
    }
}

async fn signal() {
    #[cfg(unix)]
    if let Ok(mut terms) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {_=terms.recv()=>(),_=tokio::signal::ctrl_c()=>()}
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn dispatch(cli: Cli) -> Result<bool> {
    match &cli.command {
        Action::Enroll { .. } => bail!("enrollment disabled in the development runner"),
        Action::GitCredential { .. } => return Ok(true),
        Action::Flight {
            action:
                Flight::Summary {
                    since,
                    dir: Some(dir),
                },
        } => {
            println!("{}", state::summary(dir, since)?);
            return Ok(true);
        }
        _ => (),
    }
    let mut cfg = Config::open(
        cli.config
            .as_deref()
            .context("supply --config for a synthetic hub")?,
    )?;
    let hub = Hub::new(&cfg.url)?;
    let mut success = true;
    let result = match cli.command {
        Action::Run { once } => {
            supervisor::run(cfg, once, signal()).await?;
            return Ok(true);
        }
        Action::Doctor => {
            let mut state = services::readiness(&hub.get("runners/assignments").await?);
            let accounts = runner_rust::accounts::Accounts::new(&cfg)?;
            state["runtimes"] = accounts.readiness();
            success = state["bots"]
                .as_object()
                .context("invalid readiness")?
                .values()
                .all(|row| row["ready"] == true);
            json!({"readiness":state})
        }
        Action::Status => {
            json!({"assignments":hub.get("runners/assignments").await?,"eligible":hub.get("runners/eligible").await?})
        }
        Action::Adopt { team, bot } => {
            let rows = hub.get("runners/eligible").await?;
            let mut assigned = vec![];
            for row in rows.as_array().context("expected eligible bots")? {
                let name = row["bot"].as_str().context("missing bot name")?;
                if team.as_deref().is_some_and(|v| row["team"] != v)
                    || !bot.is_empty() && !bot.iter().any(|v| v == name)
                {
                    continue;
                }
                ensure!(row["generation"].is_u64(), "missing assignment generation");
                hub.post(
                    "runners/adopt",
                    &json!({"bot":name,"expected_generation":row["generation"]}),
                    "",
                )
                .await?;
                assigned.push(name);
            }
            json!({"assigned":assigned})
        }
        Action::Profile { action } => {
            match action {
                Profile::Add {
                    name,
                    share_operator,
                } => cfg.add(&name, share_operator)?,
                Profile::Login { name, runtime } => cfg.login(&name, &runtime)?,
                Profile::List => (),
            }
            json!({"profiles":cfg.profiles,"default_profile":cfg.default_profile,"synthetic":true})
        }
        Action::Screen { action } => {
            if !matches!(action, Screen::Status) {
                cfg.screen = matches!(action, Screen::On);
                cfg.save()?;
            }
            json!({"screen":if cfg.screen{"on"}else{"off"},"set_by":"runner.json","synthetic":true})
        }
        Action::Worktree { action } => {
            let (op, repo, path, task) = match action {
                Tree::Add { repo, task } => ("add", repo, None, task),
                Tree::Setup { repo, task } => ("setup", repo, None, task),
                Tree::Attach { path, task } => (
                    "attach",
                    cfg.integrations["repo"]
                        .as_str()
                        .context("missing synthetic repo")?
                        .into(),
                    Some(path),
                    task,
                ),
            };
            let jobs = Jobs::new(&cfg.store()?.0)?;
            let mut row = json!({"repo":repo,"task_id":task,"path":path});
            if let Some(files) = cfg.integrations["repositories"].get(&repo)
                && files.is_object()
            {
                row["files"] = files.clone();
                if op == "add" {
                    jobs.worktree("seed", &row).await?;
                    jobs.worktree("sync", &row).await?;
                }
            }
            jobs.worktree(op, &row).await?
        }
        Action::Flight {
            action: Flight::Summary { since, .. },
        } => state::summary(&cfg.store()?.0, &since)?,
        Action::Enroll { .. } | Action::GitCredential { .. } => unreachable!(),
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(success)
}
