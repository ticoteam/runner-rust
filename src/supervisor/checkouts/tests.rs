use super::*;
use axum::{
    Json, Router,
    routing::{get, patch},
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, task::JoinHandle};

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    retries: CleanupRetries,
    hub: Hub,
    tree: PathBuf,
    reports: Arc<Mutex<Vec<Value>>>,
    server: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    /// One published checkout and a hub that always lists `link`.
    async fn new(link: Value) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let jobs = Jobs::new(root.path())?;
        let mut seed = link.clone();
        seed["files"] = json!({"tracked":"initial"});
        for operation in ["seed", "sync", "add"] {
            jobs.worktree(operation, &seed).await?;
        }
        let reports = Arc::new(Mutex::new(Vec::new()));
        let accepted = reports.clone();
        let app = Router::new()
            .route(
                "/api/v2/runners/me/worktrees",
                get(move || async move { Json(json!({"worktrees":[link]})) }),
            )
            .route(
                "/api/v2/tasks/first/links/link",
                patch(move |Json(body): Json<Value>| async move {
                    accepted.lock().unwrap().push(body);
                    Json(json!({}))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            tree: root.path().join("jobs/workspace/tasks/first/app"),
            root,
            jobs,
            retries: CleanupRetries::default(),
            hub,
            reports,
            server,
        })
    }

    async fn apply(&mut self, turn: Option<Value>, action: Value) -> Result<usize> {
        let lanes = turn
            .map(|turn| Lane::of(&turn))
            .transpose()?
            .into_iter()
            .collect::<Vec<_>>();
        apply(&self.hub, &self.jobs, &lanes, &action, &mut self.retries).await?;
        Ok(self.reports.lock().unwrap().len())
    }
}

fn link(state: &str, detail: Value) -> Value {
    json!({"id":"link","task_id":"first","repo":"demo/project","branch":"topic",
        "path":"tasks/first/app","owner":"bot:demo","task_status":"open",
        "state":state,"detail_json":detail.to_string()})
}

#[tokio::test]
async fn a_release_waits_for_turns_on_its_task_and_not_for_a_chat() -> Result<()> {
    let mut f = Fixture::new(link("present", json!({"release_requested":true}))).await?;
    let action = json!({"link_id":"link","action":"remove","release":true});
    for turn in [
        json!({"bot":"bot:demo","lane":"task:first","task":{"id":"sub"}}),
        json!({"bot":"bot:reviewer","lane":"main","task":{"id":"first"}}),
    ] {
        assert_eq!(f.apply(Some(turn), action.clone()).await?, 0);
        assert!(f.tree.is_dir());
    }
    let chat = json!({"bot":"bot:demo","lane":"main"});
    assert_eq!(f.apply(Some(chat), action).await?, 1);
    assert!(!f.tree.exists());
    Ok(())
}

#[tokio::test]
async fn a_restore_waits_for_its_bots_chat_as_well() -> Result<()> {
    let row = link("removed", json!({}));
    let mut f = Fixture::new(row.clone()).await?;
    f.jobs.worktree("remove", &row).await?;
    let action = json!({"link_id":"link","action":"restore"});
    for turn in [
        json!({"bot":"bot:demo","lane":"main"}),
        json!({"bot":"bot:demo","lane":"task:first","task":{"id":"first"}}),
    ] {
        assert_eq!(f.apply(Some(turn), action.clone()).await?, 0);
        assert!(!f.tree.exists());
    }
    let elsewhere = json!({"bot":"bot:demo","lane":"task:other","task":{"id":"other"}});
    assert_eq!(f.apply(Some(elsewhere), action).await?, 1);
    assert!(f.tree.is_dir());
    Ok(())
}

#[tokio::test]
async fn a_fresh_cleanup_retry_waits_for_idle_and_locks_then_checks_preservation_once() -> Result<()>
{
    use sha2::{Digest, Sha256};
    use std::fs;

    let fields = json!({"delete_requested":true,"cleanup_retry_generation":"current"});
    let mut f = Fixture::new(link("present", fields)).await?;
    let build = f.tree.join("target");
    fs::create_dir(&build)?;
    let draft = build.join(".env");
    let contents = b"unfinished fixture\0\xff";
    fs::write(&draft, contents)?;
    let ordinary = json!({"link_id":"link","action":"remove"});
    let mut retry = ordinary.clone();
    retry["cleanup_retry_generation"] = json!("current");
    let mut stale = ordinary.clone();
    stale["cleanup_retry_generation"] = json!("earlier");

    // Refusal enters backoff. A repeated heartbeat cannot try preservation.
    let reason = "kept private or special files or another repository";
    let first = f.apply(None, ordinary.clone()).await.unwrap_err();
    assert_eq!(first.to_string(), reason);
    assert!(f.retries.waiting("link", None));
    assert_eq!(f.apply(None, ordinary.clone()).await?, 0);
    assert_eq!(
        f.apply(None, stale).await.unwrap_err().to_string(),
        "cleanup request replaced"
    );

    let busy = json!({"bot":"bot:other","lane":"main","task":{"id":"first"}});
    assert_eq!(f.apply(Some(busy), retry.clone()).await?, 0);
    let key = format!("{:x}", Sha256::digest(b"repository:demo/project"));
    let lock = fs::File::options()
        .write(true)
        .open(f.root.path().join(format!("jobs/locks/{key}.lock")))?;
    lock.try_lock()?;
    let deferred = f.apply(None, retry.clone()).await.unwrap_err();
    assert_eq!(deferred.to_string(), "resource busy");
    lock.unlock()?;
    assert!(!f.retries.waiting("link", Some("current")));

    let explicit = f.apply(None, retry.clone()).await.unwrap_err();
    assert_eq!(explicit.to_string(), reason);
    assert_eq!(fs::read(&draft)?, contents);
    // The same generation must stay blocked even once deletion would succeed.
    fs::remove_file(&draft)?;
    fs::remove_dir(&build)?;
    assert_eq!(f.apply(None, retry).await?, 0);
    assert_eq!(f.apply(None, ordinary).await?, 0);
    assert_eq!(fs::read(f.tree.join("tracked"))?, b"initial");
    Ok(())
}
