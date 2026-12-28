#![cfg(unix)]
use super::super::{git, open};
use super::*;
use serde_json::json;
use std::time::UNIX_EPOCH;

async fn project(jobs: &Jobs, name: &str) -> Result<Repository> {
    let repo = Repository::new(&jobs.root, &format!("demo/{name}"))?;
    repo.seed(&json!({"files":{"notes":"original\n"}})).await?;
    repo.sync().await?;
    Ok(repo)
}

async fn checkout(
    jobs: &Jobs,
    repo: &Repository,
    bot: &str,
    id: &str,
    stamp: u64,
) -> Result<PathBuf> {
    let session = open(&jobs.root, repo.clone(), id, &json!({"bot":bot})).await?;
    let path = session.tree.dir.clone();
    if id == "draft" && stamp != 0 {
        git(&path, &["commit", "--allow-empty", "-m", "Unpushed work"]).await?;
        fs::write(path.join("draft.md"), b"staged draft\n")?;
        git(&path, &["add", "draft.md"]).await?;
        fs::write(path.join("draft.md"), b"working draft\n")?;
        fs::write(path.join("loose.md"), b"unsaved\n")?;
    }
    if stamp != 0 {
        let admin = session.tree.registration()?;
        for file in [path.clone(), admin.join("index"), admin.join("logs/HEAD")] {
            fs::File::open(file)?.set_modified(UNIX_EPOCH + Duration::from_secs(stamp))?;
        }
    }
    Ok(path)
}

#[tokio::test]
async fn fresh_answers_and_live_holds_protect_sessions_across_batches() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jobs = Jobs::new(temp.path())?;
    let gone = project(&jobs, "gone").await?;
    let back = project(&jobs, "back").await?;
    let here = project(&jobs, "here").await?;
    let draft = checkout(&jobs, &gone, "gone", "draft", 800).await?;
    let unpushed = git(&draft, &["rev-parse", "HEAD"]).await?;
    let mut controls = Vec::new();
    for n in 0..11 {
        controls.push(checkout(&jobs, &gone, "gone", &format!("clean{n}"), 1000 + n).await?);
    }
    let recent = checkout(&jobs, &gone, "gone", "recent", 0).await?;
    let returning = checkout(&jobs, &back, "back", "open", 400).await?;
    let current = checkout(&jobs, &here, "here", "paused", 300).await?;
    let held = checkout(&jobs, &gone, "gone", "held", 600).await?;
    let sweep = SessionSweep::default();
    let live = &sweep.live;
    live.held(Some(BTreeSet::new()));
    assert!(live.collect(&jobs.root)?.is_empty());
    let both = json!([{"bot":"here"},{"bot":"back"}]);
    sweep.answer(&both);
    live.held(None);
    assert!(live.collect(&jobs.root)?.is_empty());
    let holds = BTreeSet::from([held.strip_prefix(&gone.workspace)?.join("notes")]);
    live.held(Some(holds.clone()));
    let old = live.collect(&jobs.root)?;
    assert_eq!(old.len(), 12);
    sweep.wake();
    live.held(Some(holds.clone()));
    assert!(live.batch(&jobs.root, old, &|| false).await.is_empty());
    assert!(live.collect(&jobs.root)?.is_empty());
    sweep.answer(&json!([{"bot":"here"},{"bot":"other","config":{"repo":"demo/back"}}]));
    assert!(
        live.collect(&jobs.root)?
            .iter()
            .all(|item| item.bot != "back")
    );
    sweep.answer(&json!([{"bot":"here"}]));
    let pending = live.collect(&jobs.root)?;
    assert_eq!(pending.len(), 13);
    assert_eq!(pending[0].tree.dir, returning);
    // Rediscovery would mask the race. Use the original candidate vector.
    sweep.answer(&both);
    let first = live.batch(&jobs.root, pending, &|| false).await;
    assert_eq!(first.len(), 10);
    assert!(first.iter().all(|size| *size > 0));
    assert!(!draft.exists() && !controls[8].exists() && controls[9].exists());
    let remaining = live.collect(&jobs.root)?;
    assert_eq!(remaining.len(), 2);
    let second = live
        .batch(&jobs.root, remaining, &|| !controls[9].exists())
        .await;
    assert_eq!(second.len(), 1);
    assert!(controls[10].exists());
    let last = live
        .batch(&jobs.root, live.collect(&jobs.root)?, &|| false)
        .await;
    assert_eq!(last.len(), 1);
    for path in [&recent, &returning, &current, &held] {
        assert!(path.join("notes").is_file());
    }
    assert!(controls.iter().all(|path| !path.exists()));
    assert_eq!(
        git(&gone.base, &["rev-parse", "tico-session/draft"]).await?,
        unpushed
    );
    assert_eq!(
        git(
            &gone.base,
            &["show", "refs/tico/session-wip/draft:draft.md"]
        )
        .await?
        .trim(),
        "working draft"
    );
    let reopened = checkout(&jobs, &gone, "gone", "draft", 0).await?;
    assert_eq!(reopened, draft);
    assert_eq!(git(&draft, &["rev-parse", "HEAD"]).await?, unpushed);
    assert_eq!(
        git(&draft, &["show", ":draft.md"]).await?.trim(),
        "staged draft"
    );
    assert_eq!(fs::read(draft.join("draft.md"))?, b"working draft\n");
    assert_eq!(fs::read(draft.join("loose.md"))?, b"unsaved\n");
    Ok(())
}

#[tokio::test]
async fn managed_departure_uses_only_the_normal_assignment_poll() -> Result<()> {
    use crate::{state::Config, supervisor};
    use axum::{Json, Router, http::Uri, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("runner-state");
    fs::create_dir(&home)?;
    let jobs = Jobs::new(&home)?;
    let repo = project(&jobs, "idle").await?;
    let path = checkout(&jobs, &repo, "idle", "old", 100).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = temp.path().join("config.json");
    fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1,"integrations":{
        "departed_sessions":true,"disk":{"held":[],"free_bytes":0,"total_bytes":107374182400u64}}})
        .to_string(),
    )?;
    let polls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(BTreeSet::new()));
    let seen = polls.clone();
    let log = requests.clone();
    let router = Router::new()
        .route(
            "/api/v2/runners/me/events",
            get(|| async { std::future::pending::<String>().await }),
        )
        .fallback(move |uri: Uri| {
            let route = uri.path().to_owned();
            log.lock().unwrap().insert(route.clone());
            let answer = match route.as_str() {
                "/api/v2/runners/assignments" => {
                    seen.fetch_add(1, Ordering::SeqCst);
                    json!([])
                }
                "/api/v2/runners/heartbeat" => json!({"turns_at_once":1}),
                "/api/v2/jobs/claim" => json!({"attempt":null}),
                _ => json!({}),
            };
            async move { Json(answer) }
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let shutdown = async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let result = tokio::time::timeout(
        Duration::from_secs(12),
        supervisor::run(Config::open(&config)?, false, shutdown),
    )
    .await;
    server.abort();
    result??;
    assert!(!path.exists());
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    for route in requests.lock().unwrap().iter() {
        assert!(
            !route.contains("task")
                && !route.contains("worktree")
                && !route.contains("session")
                && !route.contains("repo"),
            "{route}"
        );
    }
    Ok(())
}
