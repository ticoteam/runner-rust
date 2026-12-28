//! A borrowed checkout keeps unpublished work out of the next turn, and a
//! restart reports that work without sending it.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path as Route, State},
    http::StatusCode,
    routing::post,
};
use runner_rust::{
    delivery::Delivery,
    jobs::{Jobs, SideState},
    state::{self, Config, Store},
    turn::Engine,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

const REPO: &str = "acme/bot";
const FIRST: &str = "# Fixture\n";

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()?;
    ensure!(out.status.success(), "git {} failed", args[0]);
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

struct Fixture {
    _root: tempfile::TempDir,
    config: Config,
    store: Store,
    jobs: Jobs,
    base: PathBuf,
    source: PathBuf,
}

impl Fixture {
    async fn new(url: &str) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("runner.json");
        state::write(&path, &json!({"url":url,"synthetic":true}))?;
        let config = Config::open(&path)?;
        let store = config.store()?;
        let jobs = Jobs::new(&store.0)?;
        let input = json!({"repo":REPO,"files":{"AGENT.md":FIRST}});
        for operation in ["seed", "sync"] {
            jobs.worktree(operation, &input).await?;
        }
        let state = store.0.join("jobs");
        Ok(Self {
            _root: root,
            config,
            jobs,
            base: state.join("workspace/repos/acme__bot"),
            source: state.join("sources/acme__bot"),
            store,
        })
    }

    fn edit(&self, text: &str) -> Result<()> {
        Ok(fs::write(self.base.join("AGENT.md"), text)?)
    }

    fn commit(&self) -> Result<String> {
        git(&self.base, &["commit", "-qam", "turn"])?;
        git(&self.base, &["rev-parse", "HEAD"])
    }

    fn published(&self) -> Result<String> {
        git(&self.source, &["show", "main:AGENT.md"])
    }

    fn hide_source(&self) -> Result<()> {
        Ok(fs::rename(&self.source, self.store.0.join("unavailable"))?)
    }

    /// Leave the rows and the marker of a runner that died during a turn.
    fn record(&self, id: &str, phase: &str, repository: Value) -> Result<()> {
        // Opening the side state creates the shared schema.
        drop(SideState::open(&self.store.0)?);
        let db = Connection::open(self.store.0.join("runner.sqlite"))?;
        let payload = json!({"id":id,"bot":"ops","lane":"main","burst_repository":repository});
        db.execute(
            "INSERT INTO attempts(id,payload,phase) VALUES(?1,?2,?3)",
            params![id, payload.to_string(), phase],
        )?;
        db.execute("INSERT INTO journal_owners VALUES(?1)", [id])?;
        state::write(
            &self.store.pending(id)?,
            &json!({"outcome":"interrupted","text":"","error":"runner restarted during turn"}),
        )
    }

    async fn event(&self, id: &str) -> Result<()> {
        let stream = Delivery::default().start(&self.store.0, id, |_| std::future::pending())?;
        assert_eq!(
            stream.append("message", json!({"text":"partial"})).await?,
            1
        );
        stream.abort().await;
        Ok(())
    }

    /// A new process: check the checkouts, then send what is saved.
    async fn restart(&self) -> Result<()> {
        let engine = Engine::new(&self.config)?;
        timeout(Duration::from_secs(20), engine.recover()).await?
    }

    fn settled(&self, id: &str) -> Result<(String, i64, Value)> {
        let db = Connection::open(self.store.0.join("runner.sqlite"))?;
        let (phase, ack, saved): (String, i64, String) = db.query_row(
            "SELECT phase,ack,completion FROM attempts WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok((phase, ack, serde_json::from_str(&saved)?))
    }
}

type Posts = Arc<Mutex<Vec<(String, Value)>>>;

async fn respond(
    State(posts): State<Posts>,
    Route(path): Route<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let reply = if path.ends_with("/events") {
        let last = body["events"].as_array().and_then(|rows| rows.last());
        json!({"ack_seq":last.map(|row| row["seq"].clone())})
    } else if path.ends_with("/complete") {
        json!({"accepted":true})
    } else {
        return (StatusCode::NOT_FOUND, Json(json!({})));
    };
    posts.lock().unwrap().push((path, body));
    (StatusCode::OK, Json(reply))
}

struct Hub {
    url: String,
    posts: Posts,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Hub {
    async fn new() -> Result<Self> {
        let posts = Posts::default();
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", socket.local_addr()?);
        let app = Router::new()
            .route("/api/v2/{*path}", post(respond))
            .with_state(posts.clone());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Ok(Self { url, posts, server })
    }

    fn completion(&self, id: &str) -> Result<Value> {
        let route = format!("attempts/{id}/complete");
        let posts = self.posts.lock().unwrap();
        let mut found = posts.iter().filter(|(path, _)| *path == route);
        let (_, body) = found.next().context("missing completion")?;
        ensure!(found.next().is_none(), "repeated completion");
        Ok(body.clone())
    }

    fn events(&self, id: &str) -> usize {
        let route = format!("attempts/{id}/events");
        let posts = self.posts.lock().unwrap();
        let batches = posts.iter().filter(|(path, _)| *path == route);
        batches
            .map(|(_, body)| body["events"].as_array().map_or(0, Vec::len))
            .sum()
    }
}

#[tokio::test]
async fn publication_needs_a_clean_checkout_and_an_answer_from_the_source() -> Result<()> {
    let hub = Hub::new().await?;
    let f = Fixture::new(&hub.url).await?;
    f.edit("# Published turn\n")?;
    assert!(!f.jobs.burst_published(REPO, true).await, "dirty tree");
    assert_eq!(f.published()?, FIRST.trim_end());

    let head = f.commit()?;
    assert!(!f.jobs.burst_published("acme/other", true).await);
    assert!(!f.jobs.burst_published(REPO, false).await, "never pushed");
    assert_eq!(f.published()?, FIRST.trim_end());

    assert!(f.jobs.burst_published(REPO, true).await);
    assert_eq!(f.published()?, "# Published turn");
    assert_eq!(git(&f.source, &["rev-parse", "main"])?, head);
    assert!(f.jobs.burst_published(REPO, false).await);

    // The tracking ref still has the commit. Only the source can confirm it.
    f.hide_source()?;
    assert!(!f.jobs.burst_published(REPO, true).await);
    assert_eq!(
        git(&f.base, &["rev-parse", "refs/remotes/origin/main"])?,
        head
    );
    Ok(())
}

#[tokio::test]
async fn a_turn_starts_only_when_the_checkout_has_nothing_unpublished() -> Result<()> {
    let hub = Hub::new().await?;
    let f = Fixture::new(&hub.url).await?;
    assert!(f.jobs.burst_ready(REPO).await);
    assert!(!f.jobs.burst_ready("acme/other").await);
    f.edit("# Left by a stopped turn\n")?;
    assert!(!f.jobs.burst_ready(REPO).await, "dirty tree");
    f.commit()?;
    assert!(!f.jobs.burst_ready(REPO).await, "private commit");
    assert!(f.jobs.burst_published(REPO, true).await);
    assert!(f.jobs.burst_ready(REPO).await, "published again");
    Ok(())
}

#[tokio::test]
async fn restart_checks_a_started_turns_checkout_before_sending_its_result() -> Result<()> {
    let hub = Hub::new().await?;
    let f = Fixture::new(&hub.url).await?;
    for (id, phase, problem) in [
        ("published", "running", None),
        ("local-commit", "running", Some("unpublished")),
        ("claimed", "claimed", None),
    ] {
        if id == "local-commit" {
            f.edit("# Interrupted turn\n")?;
            f.commit()?;
        }
        if phase == "claimed" {
            // The previous restart held the commit back. An unstarted turn
            // needs no answer from the source, which is now gone.
            assert_eq!(f.published()?, FIRST.trim_end());
            f.hide_source()?;
        } else {
            f.event(id).await?;
        }
        f.record(id, phase, json!(REPO))?;
        f.restart().await?;

        let sent = hub.completion(id)?;
        assert_eq!(sent["outcome"], "interrupted", "{id}");
        assert_eq!(
            sent.get("burst_checkout"),
            problem.map(|text| json!(text)).as_ref(),
            "{id}"
        );
        let (settled, ack, saved) = f.settled(id)?;
        assert_eq!(settled, "synced");
        assert_eq!(usize::try_from(ack)?, hub.events(id));
        assert_eq!(sent["last_seq"], ack);
        assert_eq!(saved["burst_checkout"], sent["burst_checkout"]);
    }
    // Nothing is left to find or to send.
    let count = hub.posts.lock().unwrap().len();
    f.restart().await?;
    assert_eq!(hub.posts.lock().unwrap().len(), count);
    assert_eq!(
        fs::read_to_string(f.base.join("AGENT.md"))?,
        "# Interrupted turn\n"
    );
    Ok(())
}

#[tokio::test]
async fn restart_accepts_a_commit_that_reached_the_source_another_way() -> Result<()> {
    let hub = Hub::new().await?;
    let f = Fixture::new(&hub.url).await?;
    f.edit("# Sent before the crash\n")?;
    let head = f.commit()?;
    let base = f.base.to_str().context("non-UTF8 path")?;
    git(
        &f.source,
        &["fetch", "-q", "--no-write-fetch-head", base, &head],
    )?;
    git(&f.source, &["merge", "-q", "--ff-only", &head])?;
    // The checkout has not heard about the push yet.
    assert!(!f.jobs.burst_ready(REPO).await);
    f.record("sent", "running", json!(REPO))?;
    f.restart().await?;
    assert!(hub.completion("sent")?["burst_checkout"].is_null());
    assert!(f.jobs.burst_ready(REPO).await);
    Ok(())
}

#[tokio::test]
async fn restart_keeps_a_saved_result_and_ignores_ordinary_turns() -> Result<()> {
    let hub = Hub::new().await?;
    let f = Fixture::new(&hub.url).await?;
    f.edit("# Unfinished\n")?;
    for (id, repository) in [("saved", json!(REPO)), ("ordinary", Value::Null)] {
        f.record(id, "running", repository)?;
    }
    state::write(
        &f.store.pending("saved")?,
        &json!({"outcome":"completed","text":"done","last_seq":0}),
    )?;
    f.record("marked", "running", json!(REPO))?;
    // A crash after the check must not lose or change its finding.
    for _ in 0..2 {
        f.jobs.recover_burst(&f.store).await?;
        let marked: Value = state::read(&f.store.pending("marked")?)?;
        assert_eq!(marked["burst_checkout"], "unpublished");
        assert_eq!(marked["outcome"], "interrupted");
    }
    f.restart().await?;
    let saved = hub.completion("saved")?;
    assert_eq!(saved["outcome"], "completed");
    assert_eq!(saved["text"], "done");
    assert!(saved["burst_checkout"].is_null());
    assert!(hub.completion("ordinary")?["burst_checkout"].is_null());
    assert_eq!(hub.completion("marked")?["burst_checkout"], "unpublished");
    assert_eq!(
        fs::read_to_string(f.base.join("AGENT.md"))?,
        "# Unfinished\n"
    );
    Ok(())
}

#[tokio::test]
async fn publication_refuses_another_branch_and_diverged_history() -> Result<()> {
    let hub = Hub::new().await?;
    let f = Fixture::new(&hub.url).await?;
    git(&f.base, &["checkout", "-q", "-b", "topic"])?;
    assert!(!f.jobs.burst_published(REPO, true).await, "no upstream");
    git(&f.base, &["checkout", "-q", "main"])?;
    assert!(f.jobs.burst_published(REPO, false).await);

    f.edit("# Mine\n")?;
    let head = f.commit()?;
    let theirs = json!({"repo":REPO,"files":{"AGENT.md":"# Theirs\n"}});
    f.jobs.worktree("seed", &theirs).await?;
    assert!(!f.jobs.burst_published(REPO, true).await, "diverged");
    assert_eq!(f.published()?, "# Theirs");
    assert_eq!(git(&f.base, &["rev-parse", "HEAD"])?, head);
    assert!(!f.jobs.burst_ready(REPO).await);
    Ok(())
}

#[tokio::test]
async fn burst_claim_checks_the_reserved_base_before_start_and_publishes_before_completion()
-> Result<()> {
    use axum::routing::get;
    for mode in ["mismatch", "dirty", "commit"] {
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let f = Fixture::new(&format!("http://{}", socket.local_addr()?)).await?;
        if mode == "mismatch" {
            f.edit("pending before claim")?;
        }
        let starts = Arc::new(Mutex::new(0));
        let observed = starts.clone();
        let base = f.base.clone();
        let source = f.source.clone();
        let answer = Arc::new(Mutex::new(None));
        let recorded = answer.clone();
        let row = Arc::new(Mutex::new(Some(json!({
            "id":"borrow","bot":"metal","generation":1,"lease_seconds":60,"lane":"main",
            "conversation":{"id":"room"},"message":{"body":"hello","id":"question"},
            "burst_repository":REPO,"config":{"repo":REPO,"runtime":"codex","model":"synthetic"}
        }))));
        let server = Router::new()
            .route("/api/v2/runners/heartbeat",post(||async {Json(json!({}))}))
            .route("/api/v2/runners/assignments",get(||async {Json(json!([]))}))
            .route("/api/v2/runners/desired",get(||async {Json(json!({"features":{}}))}))
            .route("/api/v2/runners/me/events",get(||async {""}))
            .route("/api/v2/jobs/claim",post(move || async move {
                Json(json!({"attempt":row.lock().unwrap().take()}))
            }))
            .route("/api/v2/attempts/borrow/{operation}",post(move |Route(op):Route<String>, Json(body):Json<Value>| async move {
                Json(match op.as_str() {
                    "started"=>{
                        *observed.lock().unwrap()+=1;
                        // Inject a change between placement and provider output.
                        fs::write(base.join("AGENT.md"),"during run").unwrap();
                        if mode=="commit" {
                            git(&base,&["commit","-qam","provider change"]).unwrap();
                        }
                        json!({"started":true})
                    },
                    "events"=>json!({"ack_seq":body["events"].as_array().unwrap().last().unwrap()["seq"]}),
                    "complete"=>{
                        let published=git(&source,&["show","main:AGENT.md"]).unwrap();
                        let mut saved=recorded.lock().unwrap();
                        assert!(saved.replace((body,published)).is_none());
                        json!({"accepted":true})
                    },
                    "renew"=>json!({"lease_seconds":60}),
                    _=>json!({})
                })
            }));
        let task = tokio::spawn(async move { axum::serve(socket, server).await.unwrap() });
        let output = timeout(
            Duration::from_secs(35),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_tico-runner"))
                .env_clear()
                .env("TMPDIR", std::env::temp_dir())
                .current_dir(f._root.path())
                .kill_on_drop(true)
                .arg("--config")
                .arg(f._root.path().join("runner.json"))
                .args(["run", "--once"])
                .output(),
        )
        .await??;
        task.abort();
        ensure!(output.status.success(), "runner failed in {mode}");
        assert_eq!(*starts.lock().unwrap(), i32::from(mode != "mismatch"));
        let (body, published) = answer.lock().unwrap().take().context("no completion")?;
        assert_eq!(f.settled("borrow")?.2, body);
        if mode == "commit" {
            assert_eq!(body["outcome"], "completed");
            assert!(body.get("burst_checkout").is_none());
            assert_eq!(published, "during run");
        } else {
            assert_eq!(body["outcome"], "interrupted");
            assert_eq!(
                body["burst_checkout"],
                if mode == "dirty" {
                    "unpublished"
                } else {
                    "mismatch"
                }
            );
            assert_eq!(published, FIRST.trim_end());
            assert_eq!(
                fs::read_to_string(f.base.join("AGENT.md"))?,
                if mode == "dirty" {
                    "during run"
                } else {
                    "pending before claim"
                }
            );
        }
    }
    Ok(())
}
