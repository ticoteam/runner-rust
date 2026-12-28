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
    _root: tempfile::TempDir,
    jobs: Jobs,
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
            _root: root,
            jobs,
            hub,
            reports,
            server,
        })
    }

    async fn apply(&self, turn: Option<Value>, action: Value) -> Result<usize> {
        let lanes = turn
            .map(|turn| Lane::of(&turn))
            .transpose()?
            .into_iter()
            .collect::<Vec<_>>();
        apply(&self.hub, &self.jobs, &lanes, &action).await?;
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
    let f = Fixture::new(link("present", json!({"release_requested":true}))).await?;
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
    let f = Fixture::new(row.clone()).await?;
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
