//! Exercise the actual command parser and transport against disposable fixtures.
use anyhow::Result;
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use serde_json::{Value, json};
use std::{
    fs,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const ID: &str = "f0000000-0000-0000-0000-000000000001";
const REPO: &str = "owner/demo";

#[derive(Default)]
struct Fixture {
    requests: Vec<(String, Value, String)>,
    proof: Value,
    reject: bool,
    read_only: bool,
    fail_setup: bool,
    retry_post: bool,
    retry_inventory: bool,
}

impl Fixture {
    fn respond(&mut self, route: String, body: Value, key: String) -> (StatusCode, Json<Value>) {
        self.requests.push((route.clone(), body.clone(), key));
        let mut status = StatusCode::OK;
        let link = json!({"repo":REPO,"path":"tasks/demo","branch":"task/demo","link_id":"record"});
        let response = match route.as_str() {
            "GET runners/assignments" if std::mem::take(&mut self.retry_inventory) => {
                status = StatusCode::SERVICE_UNAVAILABLE;
                json!({})
            }
            "GET runners/assignments" => json!([{"bot":"worker","config":{"runtime":"codex"}}]),
            "GET runners/eligible" => json!([{"bot":"second"}]),
            "GET runners/me/repositories" => json!({"repositories":[{
                "full_name":REPO,"access":if self.read_only {"read"} else {"write"},
                "setup_command":if self.fail_setup {"false"} else {"true"}
            }]}),
            "GET tasks/42" => json!({"task":{"id":ID}}),
            "POST task/worktrees" if std::mem::take(&mut self.retry_post) => {
                status = StatusCode::BAD_GATEWAY;
                json!({})
            }
            "POST task/worktrees" if self.reject => {
                status = StatusCode::CONFLICT;
                json!({"error":{"code":"worktree_limit","operation_id":"op-1","limit":2,
                    "detail":"opaque-diagnostic","wait":{"id":"w1","extra":"opaque-diagnostic"}}})
            }
            "POST task/worktrees" | "POST task/worktrees/attach" => {
                let mut row = link;
                row["detail"] = self.proof.clone();
                row
            }
            "PATCH task/links/record" => {
                self.proof = body;
                json!({"ok":true})
            }
            "GET task/links" => {
                let mut pending = link;
                pending["id"] = pending.as_object_mut().unwrap().remove("link_id").unwrap();
                pending["kind"] = json!("worktree");
                pending["state"] = self.proof["state"].clone();
                pending["detail_json"] = json!(self.proof.to_string());
                json!({"links":[
                    {"id":"other","repo":REPO,"kind":"worktree","state":"present","checkout_state":"ready"},
                    pending
                ]})
            }
            _ => {
                status = StatusCode::NOT_FOUND;
                json!({})
            }
        };
        (status, Json(response))
    }
}

struct Lab {
    dir: tempfile::TempDir,
    hub: Arc<Mutex<Fixture>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Lab {
    async fn new(turn: Value) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let hub = Arc::new(Mutex::new(Fixture::default()));
        let handler = hub.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| async move {
                let path = uri.path().strip_prefix("/api/v2/").unwrap();
                let path = path.replace(&format!("tasks/{ID}/"), "task/");
                let body = serde_json::from_slice(&body).unwrap_or_default();
                let key = headers
                    .get("idempotency-key")
                    .and_then(|k| k.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                handler
                    .lock()
                    .unwrap()
                    .respond(format!("{method} {path}"), body, key)
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let config = json!({"synthetic":true,"url":url,"integrations":{
            "worktree":turn, "repo":REPO, "repositories":{"owner/demo":{"example":"first"}}
        }});
        fs::write(dir.path().join("config.json"), config.to_string())?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self { dir, hub, server })
    }

    async fn run(&self, args: &str, code: i32) -> Result<Value> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
        command
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(self.dir.path())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .arg("--config")
            .arg(self.dir.path().join("config.json"))
            .args(args.split_whitespace());
        let out = timeout(Duration::from_secs(30), command.output()).await??;
        assert_eq!(out.status.code(), Some(code), "{args}");
        assert!(out.stderr.is_empty());
        let text = String::from_utf8(out.stdout)?;
        assert!(!text.contains("opaque-diagnostic"));
        assert!(!text.contains(&*self.dir.path().to_string_lossy()));
        if args.starts_with("worktree") {
            assert_eq!(text.lines().count(), 1);
        }
        Ok(serde_json::from_str(&text)?)
    }
}

#[tokio::test]
async fn diagnostics_retry_transient_inventory_without_starting_a_runner() -> Result<()> {
    let lab = Lab::new(Value::Null).await?;
    for cmd in ["status", "doctor"] {
        lab.hub.lock().unwrap().retry_inventory = true;
        let report = lab.run(cmd, 0).await?;
        if cmd == "status" {
            assert_eq!(report["eligible"][0]["bot"], "second");
        } else {
            assert_eq!(report["checks"][0]["ready"], true);
            assert_eq!(report["repositories"][0]["full_name"], REPO);
        }
    }
    let hub = lab.hub.lock().unwrap();
    assert_eq!(
        hub.requests
            .iter()
            .filter(|r| r.0 == "GET runners/assignments")
            .count(),
        4
    );
    assert_eq!(fs::read_dir(lab.dir.path())?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn offline_registration_is_repeatable_and_attach_checks_the_branch() -> Result<()> {
    let lab = Lab::new(Value::Null).await?;
    let missing = lab.run("worktree add owner/demo", 1).await?;
    assert!(missing["error"]["detail"].is_string());
    assert!(!lab.dir.path().join("runner-state").exists());
    let add = "worktree add owner/demo --task demo";
    let first = lab.run(add, 0).await?;
    assert_eq!(first["state"], "present");
    let jobs = lab.dir.path().join("runner-state/jobs");
    let example = jobs.join("workspace/tasks/demo/example");
    fs::write(&example, "edited")?;
    let second = lab.run(add, 0).await?;
    assert_eq!(second["dirty"], true);
    assert_eq!(second["behind"], 0);
    assert_eq!(first["last_commit"], second["last_commit"]);
    fs::remove_file(jobs.join("links/demo.json"))?;
    lab.run("worktree attach tasks/demo --task wrong", 1)
        .await?;
    let attached = lab.run("worktree attach tasks/demo --task demo", 0).await?;
    assert_eq!(first["expected_head"], attached["expected_head"]);
    assert_eq!(fs::read_to_string(example)?, "edited");
    assert!(lab.hub.lock().unwrap().requests.is_empty());
    Ok(())
}

#[tokio::test]
async fn worktree_grants_and_refusals_precede_local_state() -> Result<()> {
    let lab = Lab::new(json!({"bot":"worker","task_id":ID})).await?;
    lab.run("worktree attach ../other", 1).await?;
    assert!(lab.hub.lock().unwrap().requests.is_empty());
    lab.hub.lock().unwrap().read_only = true;
    lab.run("worktree add owner/demo", 1).await?;
    assert_eq!(lab.hub.lock().unwrap().requests.len(), 1);
    lab.hub.lock().unwrap().read_only = false;
    lab.hub.lock().unwrap().reject = true;
    let refused = lab.run("worktree add owner/demo", 1).await?;
    let error = &refused["error"];
    assert_eq!(error["status"], 409);
    assert_eq!(error["code"], "worktree_limit");
    assert_eq!(error["retryable"], false);
    assert_eq!(error["operation_id"], "op-1");
    assert_eq!(error["wait"], json!({"id":"w1"}));
    assert_eq!(error["limit"], 2);
    lab.hub.lock().unwrap().reject = false;
    lab.hub.lock().unwrap().proof = json!({"checkout_state":"ready"});
    lab.run("worktree add owner/demo", 1).await?;
    assert!(!lab.dir.path().join("runner-state").exists());
    Ok(())
}

#[tokio::test]
async fn registered_setup_retries_explicitly_and_reuses_the_checkout() -> Result<()> {
    let lab = Lab::new(json!({"bot":"worker","task_id":ID})).await?;
    lab.hub.lock().unwrap().fail_setup = true;
    lab.hub.lock().unwrap().retry_post = true;
    lab.run("worktree add Owner/Demo --task 42", 1).await?;
    {
        let mut hub = lab.hub.lock().unwrap();
        let calls = &hub.requests;
        assert_eq!(calls[0].0, "GET tasks/42");
        assert_eq!(calls[2].0, "POST task/worktrees");
        assert_eq!(calls[2].1, json!({"repo":REPO}));
        assert!(!calls[2].2.is_empty());
        assert_eq!(calls[2], calls[3]);
        assert_eq!(hub.proof["checkout_state"], "setup_failed");
        assert_eq!(hub.proof["setup_pending"], true);
        hub.fail_setup = false;
    }
    lab.run("worktree add owner/demo", 1).await?;
    let result = lab.run("worktree setup owner/demo", 0).await?;
    assert_eq!(result["task_id"], ID);
    assert_eq!(result["link_id"], "record");
    assert_eq!(result["checkout_state"], "ready");
    let verify = format!("worktree add owner/demo --task {}", ID.to_uppercase());
    let again = lab.run(&verify, 0).await?;
    assert_eq!(again["last_commit"], result["last_commit"]);
    let jobs = lab.dir.path().join("runner-state/jobs");
    fs::rename(jobs.join("workspace/tasks/demo"), jobs.join("kept"))?;
    lab.hub.lock().unwrap().proof["checkout_state"] = json!("setup_running");
    lab.run("worktree setup owner/demo", 1).await?;
    let hub = lab.hub.lock().unwrap();
    assert_eq!(hub.proof["state"], "present");
    assert_eq!(hub.proof["setup_pending"], false);
    assert_eq!(hub.proof["expected_head"], result["last_commit"]);
    assert_eq!(
        hub.requests
            .iter()
            .filter(|r| r.0.starts_with("PATCH "))
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn registered_attach_checks_existing_local_proof_before_reporting_ready() -> Result<()> {
    let lab = Lab::new(json!({"bot":"worker","task_id":ID,"branch":"task/demo"})).await?;
    let first = lab.run("worktree add owner/demo", 0).await?;
    let jobs = lab.dir.path().join("runner-state/jobs");
    fs::remove_file(jobs.join("links/record.json"))?;
    lab.hub.lock().unwrap().proof = Value::Null;
    let attached = lab.run("worktree attach tasks/demo", 0).await?;
    assert_eq!(attached["last_commit"], first["last_commit"]);
    let hub = lab.hub.lock().unwrap();
    let post = hub
        .requests
        .iter()
        .find(|r| r.0 == "POST task/worktrees/attach")
        .unwrap();
    assert_eq!(
        post.1,
        json!({"repo":REPO,"branch":"task/demo","path":"tasks/demo"})
    );
    assert_eq!(hub.proof["expected_base"], first["expected_base"]);
    assert_eq!(hub.proof["checkout_state"], "ready");
    Ok(())
}
