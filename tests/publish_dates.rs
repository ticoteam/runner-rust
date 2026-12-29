//! File publication on disposable fixtures with a loopback hub.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{OriginalUri, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use runner_rust::{hub::Hub, integrations::Integrations, jobs::Jobs, state::Config};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};
use tokio::{process::Command, time::timeout};

#[derive(Debug, PartialEq)]
struct Upload {
    fields: BTreeMap<String, String>,
    key: String,
    body: Vec<u8>,
}

#[derive(Default)]
struct Trace {
    turns: VecDeque<Value>,
    completed: Vec<Value>,
    dates: Vec<Value>,
    known: Vec<String>,
    replace: Option<PathBuf>,
    no_dates: bool,
    statuses: VecDeque<StatusCode>,
    uploads: Vec<Upload>,
}

async fn respond(
    State(shared): State<Arc<Mutex<Trace>>>,
    OriginalUri(uri): OriginalUri,
    Query(fields): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut trace = shared.lock().unwrap();
    let key = || headers["idempotency-key"].to_str().unwrap().to_owned();
    let data = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let answer = match uri.path() {
        "/api/v2/files/dates" => {
            assert!(key().starts_with("file-dates:ops:"));
            trace.dates.push(data);
            if let Some(path) = trace.replace.take() {
                fs::write(path, "replacement").unwrap();
            }
            if trace.no_dates {
                return StatusCode::NOT_FOUND.into_response();
            }
            json!({"known":trace.known})
        }
        "/api/v2/files/uploads" => {
            assert_eq!(headers["content-type"], "application/octet-stream");
            trace.uploads.push(Upload {
                fields,
                key: key(),
                body: body.to_vec(),
            });
            if let Some(status) = trace.statuses.pop_front() {
                return status.into_response();
            }
            json!({})
        }
        "/api/v2/runners/heartbeat" => json!({"turns_at_once":1}),
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/runners/me/events" => return "".into_response(),
        "/api/v2/jobs/claim" => json!({"attempt":trace.turns.pop_front()}),
        route if route.ends_with("/start-place") => json!({"reserved":true}),
        route if route.ends_with("/started") => json!({"started":true}),
        route if route.ends_with("/renew") => json!({"lease_seconds":60}),
        route if route.ends_with("/inputs") => json!({"messages":[]}),
        route if route.ends_with("/events") => {
            let last = data["events"].as_array().unwrap().last().unwrap();
            json!({"ack_seq":last["seq"]})
        }
        route if route.ends_with("/complete") => {
            trace.completed.push(data);
            json!({"accepted":true})
        }
        _ => json!({}),
    };
    Json(answer).into_response()
}

struct Fixture {
    _temp: tempfile::TempDir,
    config: PathBuf,
    root: PathBuf,
    hub: Hub,
    trace: Arc<Mutex<Trace>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let config = temp.path().join("runner.json");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        fs::write(
            &config,
            json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
        )?;
        let root = Config::open(&config)?.store()?.0;
        let trace = Arc::new(Mutex::new(Trace::default()));
        let app = Router::new().fallback(respond).with_state(trace.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            _temp: temp,
            config,
            root,
            hub: Hub::new(&url)?,
            trace,
            server,
        })
    }

    fn publisher(&self) -> Result<Integrations> {
        Integrations::new(self.hub.clone(), &self.root)
    }

    fn checkout(&self) -> Result<PathBuf> {
        let dir = self.root.join("checkout");
        fs::create_dir_all(dir.join("reports"))?;
        Ok(dir)
    }

    async fn run(&self) -> Result<()> {
        let output = timeout(
            Duration::from_secs(30),
            Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(&self.root)
                .kill_on_drop(true)
                .arg("--config")
                .arg(&self.config)
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        ensure!(output.status.success(), "synthetic runner failed");
        Ok(())
    }
}

fn stamp(path: &Path, seconds: u64) -> Result<()> {
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))?;
    Ok(())
}

#[tokio::test]
async fn completed_turn_dates_clean_dirty_and_new_files_and_survives_scan_errors() -> Result<()> {
    let f = Fixture::new().await?;
    let jobs = Jobs::new(&f.root)?;
    let seed = json!({"repo":"acme/demo","files":{
        "reports/[a].md":"literal", "reports/dirty.md":"old"
    }});
    jobs.worktree("seed", &seed).await?;
    let log = fs::read_to_string(f.root.join("jobs/sources/acme__demo/.git/logs/HEAD"))?;
    let committed = log
        .split_once('\t')
        .unwrap()
        .0
        .split_whitespace()
        .rev()
        .nth(1)
        .unwrap()
        .parse::<f64>()?;
    jobs.worktree("sync", &seed).await?;
    let dir = f.root.join("jobs/workspace/repos/acme__demo/reports");
    fs::write(dir.join("dirty.md"), "edited")?;
    fs::write(dir.join("new.md"), "untracked")?;
    for (name, seconds) in [("[a].md", 10), ("dirty.md", 20), ("new.md", 30)] {
        stamp(&dir.join(name), seconds)?;
    }
    {
        let mut trace = f.trace.lock().unwrap();
        trace.known.push("reports/new.md".into());
        for (id, folder) in [("bad", "../outside"), ("good", "reports")] {
            trace.turns.push_back(json!({
                "id":id,"bot":"ops","lane":"main","generation":1,
                "config":{"runtime":"codex","model":"synthetic","repo":"acme/demo",
                    "files":{"publish":[folder]}},
                "conversation":{"id":"room"},
                "message":{"id":id,"body":"hello","from_actor":"human:test"}
            }));
        }
    }
    f.run().await?;
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.completed.len(), 2);
    assert!(trace.completed.iter().all(|c| c["outcome"] == "completed"));
    assert_eq!(trace.dates.len(), 1);
    assert_eq!(trace.dates[0]["attempt"], "good");
    let files = trace.dates[0]["files"].as_array().unwrap();
    let time = |name: &str| {
        files.iter().find(|v| v["path"] == name).unwrap()["modified"]
            .as_f64()
            .unwrap()
    };
    assert_eq!(time("reports/[a].md"), committed);
    assert_eq!(time("reports/dirty.md"), 20.0);
    assert_eq!(time("reports/new.md"), 30.0);
    assert_eq!(trace.uploads.len(), 2);
    for upload in &trace.uploads {
        assert_eq!(upload.fields["attempt"], "good");
        assert_eq!(
            upload.fields["modified"],
            format!("{:.3}", time(&upload.fields["path"]))
        );
        assert_ne!(upload.body, b"untracked");
    }
    Ok(())
}

#[tokio::test]
async fn restart_retries_the_original_request_and_holds_the_registered_tree() -> Result<()> {
    let f = Fixture::new().await?;
    let jobs = Jobs::new(&f.root)?;
    let tree = json!({"repo":"acme/demo","link_id":"fixture","task_id":"task",
        "path":"tasks/demo","branch":"topic","files":{"reports/file.md":"content"}});
    for operation in ["seed", "sync", "add"] {
        jobs.worktree(operation, &tree).await?;
    }
    let dir = f.root.join("jobs/workspace/tasks/demo");
    f.trace
        .lock()
        .unwrap()
        .statuses
        .push_back(StatusCode::TOO_MANY_REQUESTS);
    let first = f
        .publisher()?
        .publish_turn("ops", "one", &dir, &json!({}))
        .await?;
    assert_eq!(first.pending, 1);
    assert!(Integrations::pending_under(&f.root, &dir));
    assert!(!Integrations::pending_under(&f.root, &f.root.join("other")));
    assert!(jobs.worktree("remove", &tree).await.is_err());
    stamp(&dir.join("reports/file.md"), 15)?;
    let retry = f.publisher()?.retry_files().await?;
    assert_eq!((retry.pending, retry.synced), (0, 1));
    assert!(!Integrations::pending_under(&f.root, &dir));
    {
        let trace = f.trace.lock().unwrap();
        assert_eq!(trace.dates.len(), 1);
        assert_eq!(trace.uploads.len(), 2);
        assert_eq!(trace.uploads[0], trace.uploads[1]);
        assert_eq!(trace.uploads[0].fields["attempt"], "one");
    }
    let ledger = f.root.join("file-outbox/ops.json");
    let saved = fs::read(&ledger)?;
    fs::write(&ledger, "{")?;
    assert!(Integrations::pending_under(&f.root, &dir));
    assert!(jobs.worktree("remove", &tree).await.is_err());
    fs::write(&ledger, saved)?;
    jobs.worktree("remove", &tree).await?;
    assert!(!dir.exists());
    Ok(())
}

#[tokio::test]
async fn changed_during_dating_or_before_retry_never_sends_unmatched_bytes() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = f.checkout()?;
    let file = dir.join("reports/file.md");
    fs::write(&file, "original")?;
    f.trace.lock().unwrap().replace = Some(file.clone());
    let publisher = f.publisher()?;
    publisher.publish("ops", &dir).await?;
    assert!(f.trace.lock().unwrap().uploads.is_empty());
    assert!(!Integrations::pending_under(&f.root, &dir));
    {
        let mut trace = f.trace.lock().unwrap();
        trace.no_dates = true;
        trace.statuses.push_back(StatusCode::SERVICE_UNAVAILABLE);
    }
    assert_eq!(publisher.publish("ops", &dir).await?.pending, 1);
    fs::write(&file, "latest")?;
    assert_eq!(f.publisher()?.retry_files().await?.pending, 0);
    assert_eq!(publisher.publish("ops", &dir).await?.synced, 1);
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.uploads.len(), 2);
    assert_eq!(trace.uploads[0].body, b"replacement");
    assert_eq!(trace.uploads[1].body, b"latest");
    assert_ne!(trace.uploads[0].key, trace.uploads[1].key);
    Ok(())
}

#[tokio::test]
async fn twentieth_retryable_failure_reports_once_and_releases_the_folder() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = f.checkout()?;
    fs::write(dir.join("reports/a.md"), "test")?;
    f.trace.lock().unwrap().statuses = vec![StatusCode::SERVICE_UNAVAILABLE; 20].into();
    let publisher = f.publisher()?;
    assert_eq!(publisher.publish("ops", &dir).await?.pending, 1);
    for _ in 1..19 {
        assert_eq!(publisher.retry_files().await?.pending, 1);
    }
    assert_eq!(publisher.retry_files().await?.failed, 1);
    assert!(!Integrations::pending_under(&f.root, &dir));
    assert_eq!(f.publisher()?.publish("ops", &dir).await?.failed, 1);
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.uploads.len(), 21);
    let failed = &trace.uploads[20];
    assert_eq!(failed.fields["sync"], "failed");
    assert!(failed.body.is_empty());
    assert_eq!(failed.key, format!("{}:not-synced", trace.uploads[0].key));
    Ok(())
}

#[tokio::test]
async fn manifest_page_exclusion_date_batches_and_bounded_replay() -> Result<()> {
    let f = Fixture::new().await?;
    let dir = f.checkout()?;
    fs::write(dir.join("bot.yaml"), "files:\n  publish: [exports]\n")?;
    fs::create_dir(dir.join("exports"))?;
    fs::write(dir.join("reports/skip.md"), "skip")?;
    let marker = dir.join(".tico-make-page-attempt");
    fs::write(&marker, "page")?;
    for i in 0..501 {
        fs::write(dir.join(format!("exports/{i}.txt")), "report")?;
    }
    let publisher = f.publisher()?;
    publisher.publish("ops", &dir).await?;
    assert!(f.trace.lock().unwrap().dates.is_empty());
    fs::remove_file(marker)?;
    f.trace.lock().unwrap().known = (0..460).map(|i| format!("exports/{i}.txt")).collect();
    let first = publisher.publish("ops", &dir).await?;
    assert_eq!((first.known, first.synced, first.pending), (460, 20, 21));
    assert_eq!(publisher.retry_files().await?.synced, 20);
    assert_eq!(publisher.retry_files().await?.synced, 0);
    assert_eq!(publisher.publish("ops", &dir).await?.synced, 1);
    let trace = f.trace.lock().unwrap();
    let sizes: Vec<_> = trace
        .dates
        .iter()
        .map(|d| d["files"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, [500, 1, 1]);
    assert_eq!(trace.uploads.len(), 41);
    assert!(trace.uploads.iter().all(|u| u.body == b"report"));
    Ok(())
}

#[tokio::test]
async fn undated_legacy_digest_is_confirmed_once_and_zero_time_is_absent() -> Result<()> {
    use sha2::{Digest, Sha256};

    let f = Fixture::new().await?;
    let dir = f.checkout()?;
    fs::write(dir.join("reports/one.md"), "old")?;
    fs::write(dir.join("reports/two.md"), "new")?;
    stamp(&dir.join("reports/two.md"), 0)?;
    let outbox = f.root.join("file-outbox");
    fs::create_dir(&outbox)?;
    let record = json!({"reports/one.md":{
        "digest":format!("{:x}",Sha256::digest(b"old")), "tries":0, "synced":true
    }});
    fs::write(outbox.join("ops.json"), record.to_string())?;
    f.trace.lock().unwrap().known.push("reports/one.md".into());
    let published = f.publisher()?.publish("ops", &dir).await?;
    assert_eq!((published.known, published.synced), (1, 1));
    assert_eq!(f.publisher()?.publish("ops", &dir).await?.known, 2);
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.dates.len(), 1);
    let files = trace.dates[0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(
        files
            .iter()
            .any(|file| { file["path"] == "reports/two.md" && file["modified"].is_null() })
    );
    assert_eq!(trace.uploads.len(), 1);
    assert!(!trace.uploads[0].fields.contains_key("modified"));
    Ok(())
}

#[tokio::test]
async fn legacy_retry_holds_only_matching_bytes_until_rebound_by_a_scan() -> Result<()> {
    use sha2::{Digest, Sha256};

    let f = Fixture::new().await?;
    let dir = f.checkout()?;
    let other = f.root.join("other");
    fs::create_dir_all(other.join("reports"))?;
    fs::write(dir.join("reports/one.md"), "pending")?;
    let outbox = f.root.join("file-outbox");
    fs::create_dir(&outbox)?;
    let record = json!({"reports/one.md":{
        "digest":format!("{:x}",Sha256::digest(b"pending")),
        "modified":123.0, "tries":1, "synced":false
    }});
    fs::write(outbox.join("ops.json"), record.to_string())?;
    assert!(Integrations::pending_under(&f.root, &dir));
    assert!(!Integrations::pending_under(&f.root, &other));
    fs::write(other.join("reports/one.md"), "unrelated")?;
    assert!(!Integrations::pending_under(&f.root, &other));
    assert_eq!(f.publisher()?.retry_files().await?.synced, 0);
    assert_eq!(f.publisher()?.publish("ops", &dir).await?.synced, 1);
    assert!(!Integrations::pending_under(&f.root, &dir));
    Ok(())
}
