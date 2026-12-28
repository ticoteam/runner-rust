use anyhow::Result;
use axum::{Json, Router, extract::Path, http::StatusCode, routing::post};
use runner_rust::{
    catalog::{Catalog, eligible},
    hub::Hub,
    jobs::Jobs,
    services,
    state::{Config, write},
    turn::Control,
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, time::Duration};
use tempfile::TempDir;
use tokio::sync::{mpsc, watch};

struct Lab {
    _dir: TempDir,
    config: Config,
    reports: mpsc::UnboundedReceiver<(String, Value)>,
}

impl Lab {
    async fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let (tx, reports) = mpsc::unbounded_channel();
        let app = Router::new().route(
            "/api/v2/bots/{bot}/template/refresh",
            post(
                move |Path(bot): Path<String>, Json(body): Json<Value>| async move {
                    tx.send((bot, body)).unwrap();
                    // Old hubs can refuse the report after a successful refresh.
                    StatusCode::NOT_FOUND
                },
            ),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let path = dir.path().join("runner.json");
        write(
            &path,
            &json!({"synthetic":true,"url":url,"integrations":{"catalog":{
                "runner_id":"fixture","release":"1.0.0",
                "templates":{
                    "assistant":{"bootstrap":true,"files":{"AGENTS.md":"Welcome {{bot_name}}"}},
                    "agent-ops":{"bootstrap":true,"files":{"AGENTS.md":"Agent Ops"}},
                    "starter":{"files":{"AGENTS.md":"Initial","skills/old.md":"old",
                        "knowledge/local.md":"old","knowledge/company.md":"untouched"}}
                }
            }}}),
        )?;
        Ok(Self {
            _dir: dir,
            config: Config::open(&path)?,
            reports,
        })
    }

    fn catalog(&self) -> Result<Catalog> {
        Catalog::new(&self.config, Hub::new(&self.config.url)?)
    }

    fn settings(&mut self) -> &mut Value {
        &mut self.config.integrations["catalog"]
    }

    fn checkout(&self, bot: &str) -> PathBuf {
        self.config
            .root()
            .join(format!("runner-state/jobs/workspace/repos/fixtures__{bot}"))
    }

    fn source(&self, bot: &str) -> PathBuf {
        self.config
            .root()
            .join(format!("runner-state/jobs/sources/fixtures__{bot}"))
    }
}

fn row(bot: &str, template: &str) -> Value {
    json!({"bot":bot,"runner_id":"fixture","generation":1,"repository_present":false,
        "config":{"runtime":"codex","template":template}})
}

async fn main_lane(catalog: &Catalog, row: &Value) -> Result<Value> {
    let (_tx, rx) = watch::channel(Control::Run);
    Ok(catalog.prepare(row, rx).await?.into_owned())
}

#[tokio::test]
async fn bootstrap_filters_assignments_and_prefers_existing_history() -> Result<()> {
    assert!(eligible("assistant", &Value::Null));
    assert!(eligible("botops", &json!({})));
    assert!(eligible("librarian", &json!({})));
    assert!(eligible("other", &json!({"template":"starter"})));
    assert!(!eligible("other", &json!({})));
    let lab = Lab::new().await?;
    let jobs = Jobs::new(&lab.config.store()?.0)?;
    jobs.worktree(
        "seed",
        &json!({"repo":"fixtures/history","files":{"AGENT.md":"prior history"}}),
    )
    .await?;
    let mut entries = vec![
        row("assistant", ""),
        row("botops", "botops"),
        row("history", "assistant"),
        row("remote", "assistant"),
        row("ordinary", "starter"),
        row("retired", "gone"),
        row("moved", "assistant"),
        row("foreign", "assistant"),
    ];
    entries[0]["config"]["display_name"] = json!("Test");
    entries[3]["history"] = json!("present");
    entries[5]["config"]["materialize"] = json!(true);
    entries[5]["config"]["description"] = json!("Synthetic role");
    entries[6]["history"] = json!("unknown");
    entries[6]["generation"] = json!(2);
    entries[7]["runner_id"] = json!("other");
    let mut assignments = json!({"assignments":entries});
    let catalog = lab.catalog()?;
    catalog.bootstrap(&mut assignments).await;
    let rows = assignments["assignments"].as_array().unwrap();
    for (entry, expected) in rows
        .iter()
        .zip([true, true, true, false, false, true, false, false])
    {
        assert_eq!(entry["repository_present"], expected, "{}", entry["bot"]);
    }
    for (bot, file, text) in [
        ("assistant", "AGENTS.md", "Welcome Test"),
        ("botops", "AGENTS.md", "Agent Ops"),
        ("history", "AGENT.md", "prior history"),
        ("retired", "AGENTS.md", "# retired\n\nSynthetic role\n"),
    ] {
        assert_eq!(fs::read_to_string(lab.checkout(bot).join(file))?, text);
    }
    assert!(!lab.checkout("history").join("AGENTS.md").exists());
    assert!(!lab.source("foreign").exists());
    Ok(())
}

#[tokio::test]
async fn failed_bootstrap_is_scoped_to_the_retry_window_and_placement() -> Result<()> {
    let mut lab = Lab::new().await?;
    lab.settings()["templates"]["bad"] = json!({
        "bootstrap":true,"files":{"AGENTS.md":"unsafe","skills/../outside":"never"}
    });
    let catalog = lab.catalog()?;
    let mut rows = json!([row("trial", "bad"), row("other", "bad")]);
    catalog.bootstrap(&mut rows).await;
    assert!(!lab.source("trial").exists());
    let mut readiness = services::readiness(&rows);
    catalog.readiness(&mut readiness);
    assert_eq!(readiness["bots"]["trial"]["ready"], false);
    assert_eq!(
        readiness["bots"]["trial"]["problems"],
        json!(["Could not set up trial from the catalog"])
    );
    rows[0]["config"]["template"] = json!("assistant");
    rows[1]["config"]["template"] = json!("assistant");
    rows[1]["generation"] = json!(2);
    catalog.bootstrap(&mut rows).await;
    assert_eq!(rows[0]["repository_present"], false);
    assert_eq!(rows[1]["repository_present"], true);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(120)).await;
    tokio::time::resume();
    catalog.bootstrap(&mut rows).await;
    assert_eq!(rows[0]["repository_present"], true);
    assert_eq!(services::readiness(&rows)["bots"]["trial"]["ready"], true);
    rows[0]["runner_id"] = json!("away");
    catalog.bootstrap(&mut rows).await;
    let mut stale = services::readiness(&json!([row("trial", "bad")]));
    catalog.readiness(&mut stale);
    assert_eq!(
        stale["bots"]["trial"]["problems"],
        json!(["Missing checkout"])
    );
    Ok(())
}

#[tokio::test]
async fn refresh_only_once_preserves_edits_and_publishes_at_main_lane_end() -> Result<()> {
    let mut lab = Lab::new().await?;
    let mut entry = row("seat", "starter");
    entry["config"]["materialize"] = json!(true);
    lab.catalog()?.bootstrap(&mut json!([entry])).await;
    let repo = lab.checkout("seat");
    fs::write(repo.join("knowledge/local.md"), "edited")?;
    fs::write(repo.join("notes"), "private fixture")?;
    lab.settings()["release"] = json!("2.0.0");
    lab.settings()["templates"]["starter"]["files"] = json!({
        "AGENTS.md":"second","skills/new.md":"new","knowledge/local.md":"second",
        "knowledge/company.md":"ignored"
    });
    let catalog = lab.catalog()?;
    let placed = main_lane(&catalog, &entry).await?;
    assert_eq!(placed["config"]["repo"], "fixtures/seat");
    let (bot, report) = lab.reports.try_recv()?;
    assert_eq!(bot, "seat");
    assert_eq!(
        report,
        json!({"template":"starter","to_version":"2.0.0",
        "added":["skills/new.md"],"removed":["skills/old.md"],
        "updated":["AGENTS.md"],"kept":["knowledge/local.md"]})
    );
    assert!(catalog.unpushed("seat"));
    assert_eq!(
        fs::read_to_string(repo.join("knowledge/local.md"))?,
        "edited"
    );
    assert_eq!(
        fs::read_to_string(repo.join("knowledge/company.md"))?,
        "untouched"
    );
    let source = lab.source("seat");
    assert_eq!(fs::read_to_string(source.join("AGENTS.md"))?, "Initial");
    main_lane(&catalog, &entry).await?;
    assert!(lab.reports.try_recv().is_err());
    catalog.finish(&entry).await;
    assert!(!catalog.unpushed("seat"));
    assert_eq!(fs::read_to_string(source.join("AGENTS.md"))?, "second");
    assert_eq!(
        fs::read_to_string(source.join("knowledge/local.md"))?,
        "old"
    );
    assert!(!source.join("notes").exists());
    assert!(!source.join("skills/old.md").exists());
    entry["config"]["template_version"] = json!("2.0.0");
    main_lane(&lab.catalog()?, &entry).await?;
    assert!(lab.reports.try_recv().is_err());
    lab.settings()["release"] = json!("v2.0.0-rc.9");
    lab.settings()["templates"]["starter"]["files"]["AGENTS.md"] = json!("rollback");
    main_lane(&lab.catalog()?, &entry).await?;
    assert_eq!(fs::read_to_string(repo.join("AGENTS.md"))?, "second");
    assert!(lab.reports.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn unpublished_builtin_refresh_blocks_task_until_retry_and_honors_stop() -> Result<()> {
    let mut lab = Lab::new().await?;
    let entry = row("assistant", "");
    lab.catalog()?.bootstrap(&mut json!([entry])).await;
    fs::write(
        lab.checkout("assistant").join("AGENTS.md"),
        "local\nMailbox: lab@example.invalid\n## Job description\nTest fixtures",
    )?;
    lab.settings()["templates"]["assistant"]["files"]["AGENTS.md"] = json!("new {{mailbox}}");
    let expected = "new lab@example.invalid\n\n## Job description\nTest fixtures\n";
    let catalog = lab.catalog()?;
    main_lane(&catalog, &entry).await?;
    assert!(catalog.unpushed("assistant"));
    let source = lab.source("assistant");
    fs::write(source.join("hold"), "busy")?;
    catalog.finish(&entry).await;
    assert!(catalog.unpushed("assistant"));
    let mut task = entry.clone();
    task["worktree"] = json!({"repo":"fixtures/assistant","task_id":"test","link_id":"lane",
        "branch":"topic","path":"tasks/test"});
    let (tx, rx) = watch::channel(Control::Run);
    let wait = catalog.prepare(&task, rx);
    tokio::pin!(wait);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut wait)
            .await
            .is_err()
    );
    tx.send_replace(Control::Lost);
    wait.await?;
    assert!(catalog.unpushed("assistant"));
    fs::remove_file(source.join("hold"))?;
    let (_tx, rx) = watch::channel(Control::Run);
    tokio::time::timeout(Duration::from_secs(20), catalog.prepare(&task, rx)).await??;
    assert!(!catalog.unpushed("assistant"));
    assert_eq!(fs::read_to_string(source.join("AGENTS.md"))?, expected);
    let store = lab.config.store()?;
    Jobs::new(&store.0)?
        .worktree("add", &task["worktree"])
        .await?;
    let path = store.0.join("jobs/workspace/tasks/test/AGENTS.md");
    assert_eq!(fs::read_to_string(path)?, expected);
    Ok(())
}

#[tokio::test]
async fn absent_templates_and_shared_copies_do_not_rewrite_or_repeat_reports() -> Result<()> {
    let mut lab = Lab::new().await?;
    let mut entry = row("other", "retired");
    let catalog = lab.catalog()?;
    assert_eq!(main_lane(&catalog, &entry).await?, entry);
    assert_eq!(
        lab.reports.try_recv()?.1,
        json!({"template":"retired","missing":true})
    );
    entry["config"]["template_missing"] = json!("retired");
    main_lane(&lab.catalog()?, &entry).await?;
    entry["config"]["template"] = json!("another");
    entry["config"]["shared_from"] = json!("owner");
    main_lane(&lab.catalog()?, &entry).await?;
    assert!(lab.reports.try_recv().is_err());
    assert!(!lab.source("other").exists());
    Ok(())
}
