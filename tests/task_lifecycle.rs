use anyhow::{Result, ensure};
use runner_rust::jobs::Jobs;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    future::ready,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const PHASES: [&str; 4] = ["initializing", "checkout_ready", "setup_running", "ready"];

struct Fixture {
    _root: tempfile::TempDir,
    jobs: Jobs,
    state: PathBuf,
    base: PathBuf,
    source: PathBuf,
    /// `tasks/first`, the folder that holds the task's checkout.
    folder: PathBuf,
    tree: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .args(args)
        .output()?;
    ensure!(output.status.success(), "fixture Git operation failed");
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn row() -> Value {
    json!({"repo":"demo/project", "task_id":"first", "link_id":"link",
        "branch":"topic", "path":"tasks/first/app"})
}

fn write(path: PathBuf, body: &str) -> Result<()> {
    fs::create_dir_all(path.parent().expect("fixture folder"))?;
    fs::write(path, body)?;
    Ok(())
}

impl Fixture {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let store = root.path().join("runner-state");
        fs::create_dir(&store)?;
        let jobs = Jobs::new(&store)?;
        let seed = json!({"repo":"demo/project", "files":{
            "tracked":"initial", "node_modules/kept":"tracked", ".gitignore":"private/\ntarget/\n"
        }});
        for op in ["seed", "sync"] {
            jobs.worktree(op, &seed).await?;
        }
        let state = store.canonicalize()?.join("jobs");
        let folder = state.join("workspace/tasks/first");
        Ok(Self {
            _root: root,
            jobs,
            base: state.join("workspace/repos/demo__project"),
            source: state.join("sources/demo__project"),
            tree: folder.join("app"),
            folder,
            state,
        })
    }

    /// A linked worktree made by hand, as an attached one is.
    fn link(&self, dir: &Path, branch: &[&str]) -> Result<()> {
        let mut args = vec!["worktree", "add"];
        args.extend(branch);
        args.extend([dir.to_str().expect("fixture path"), "origin/main"]);
        git(&self.base, &args)?;
        Ok(())
    }

    async fn attached() -> Result<Self> {
        let f = Self::new().await?;
        f.link(&f.tree, &["--no-track", "-b", "topic"])?;
        f.jobs.attach_worktree(&row()).await?;
        Ok(f)
    }

    /// Prepare a reservation whose recorder refuses the report at `fail`.
    async fn prepare(&self, input: &Value, fail: usize) -> (Vec<Value>, Result<Value>) {
        let mut accepted = Vec::new();
        let result = self
            .jobs
            .prepare_worktree(input, |report| {
                ready(if accepted.len() == fail {
                    Err(anyhow::anyhow!("report refused"))
                } else {
                    accepted.push(report);
                    Ok(())
                })
            })
            .await;
        (accepted, result)
    }
}

fn admin(tree: &Path) -> Result<PathBuf> {
    Ok(git(tree, &["rev-parse", "--absolute-git-dir"])?.into())
}

fn phases(reports: &[Value]) -> Vec<&str> {
    reports
        .iter()
        .map(|report| report["checkout_state"].as_str().unwrap_or_default())
        .collect()
}

/// The hub row as it stands after the last accepted report.
fn recorded(report: Option<&Value>, setup: &str) -> Value {
    let mut input = row();
    input["setup_command"] = json!(setup);
    input["detail_json"] = json!(match report {
        Some(report) => report.to_string(),
        None => json!({"checkout_state":"queued", "setup_pending":true}).to_string(),
    });
    input
}

#[tokio::test]
async fn attached_checkout_replays_its_first_proof_and_closing_saves_the_draft() -> Result<()> {
    let f = Fixture::new().await?;
    f.link(&f.tree, &["--no-track", "-b", "topic"])?;
    let first = f.jobs.attach_worktree(&row()).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    assert_eq!(first["state"], "present");
    assert_eq!(first["setup_pending"], false);
    assert_eq!(first["expected_head"], head);
    assert_eq!(first["checkout_target"], head);

    let mut edit = row();
    edit["files"] = json!({"tracked":"committed later"});
    f.jobs.worktree("commit", &edit).await?;
    let again = f.jobs.attach_worktree(&row()).await?;
    assert_eq!(again["expected_head"], head);
    assert_ne!(again["last_commit"], head);

    fs::write(f.tree.join("draft"), "unsaved")?;
    let closed = f.jobs.close_worktree(&row(), || true).await?;
    assert_eq!(closed["state"], "removed");
    assert!(!f.tree.exists());
    let saved = |file: &str| git(&f.source, &["show", &format!("wip/link:{file}")]);
    assert_eq!(saved("draft")?, "unsaved");
    assert_eq!(saved("tracked")?, "committed later");
    // A lost reply is answered again without a checkout.
    let replayed = f.jobs.close_worktree(&row(), || true).await?;
    assert_eq!(replayed["state"], "removed");
    Ok(())
}

#[tokio::test]
async fn attach_refuses_incomplete_pending_and_already_owned_checkouts() -> Result<()> {
    let f = Fixture::new().await?;
    f.link(&f.tree, &["--no-track", "-b", "topic"])?;
    let record = f.state.join("links/link.json");

    let mut pending = row();
    pending["detail_json"] = json!(r#"{"setup_pending":true}"#);
    assert!(f.jobs.attach_worktree(&pending).await.is_err());
    fs::remove_file(f.tree.join("tracked"))?;
    assert!(f.jobs.attach_worktree(&row()).await.is_err());
    git(&f.tree, &["checkout", "--", "tracked"])?;
    let lock = admin(&f.tree)?.join("locked");
    fs::write(&lock, "initializing")?;
    assert!(f.jobs.attach_worktree(&row()).await.is_err());
    assert!(!record.exists());

    fs::remove_file(&lock)?;
    f.jobs.attach_worktree(&row()).await?;
    let mut other = row();
    other["task_id"] = json!("second");
    other["link_id"] = json!("other");
    assert!(f.jobs.attach_worktree(&other).await.is_err());
    assert!(!f.state.join("links/other.json").exists());
    Ok(())
}

#[tokio::test]
async fn a_task_reopened_after_its_backup_keeps_the_checkout_until_it_closes_again() -> Result<()> {
    let f = Fixture::attached().await?;
    fs::write(f.tree.join("draft"), "unsaved")?;
    write(f.folder.join("venv/pyvenv.cfg"), "")?;
    assert!(f.jobs.close_worktree(&row(), || false).await.is_err());
    assert!(git(&f.source, &["rev-parse", "wip/link"]).is_err());

    let asked = Cell::new(0);
    let reopened = || {
        asked.set(asked.get() + 1);
        asked.get() == 1
    };
    assert!(f.jobs.close_worktree(&row(), reopened).await.is_err());
    assert_eq!(asked.get(), 2);
    assert_eq!(fs::read_to_string(f.tree.join("draft"))?, "unsaved");
    assert!(f.folder.join("venv").is_dir());
    let copy = git(&f.source, &["rev-parse", "wip/link"])?;
    assert_eq!(copy, git(&f.tree, &["rev-parse", "HEAD"])?);

    let closed = f.jobs.close_worktree(&row(), || true).await?;
    assert_eq!(closed["state"], "removed");
    assert_eq!(git(&f.source, &["rev-parse", "wip/link"])?, copy);
    assert!(!f.folder.exists());
    Ok(())
}

#[tokio::test]
async fn closing_clears_rebuildable_scratch_and_keeps_notes_and_unsaved_checkouts() -> Result<()> {
    let f = Fixture::attached().await?;
    let dirty = f.folder.join("dirty");
    let local = f.folder.join("local");
    f.link(&f.folder.join("suite"), &["--detach"])?;
    f.link(&dirty, &["--detach"])?;
    f.link(&local, &["--detach"])?;
    fs::write(dirty.join("tracked"), "unsaved")?;
    write(dirty.join("env/pyvenv.cfg"), "")?;
    // Ignored notes are invisible to an ordinary status.
    write(local.join("private/note"), "only copy")?;
    write(f.folder.join("venv/pyvenv.cfg"), "")?;
    write(
        f.folder.join("objects/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )?;
    write(f.folder.join("tmp-pytest/result"), "")?;
    write(f.folder.join("notes.md"), "keep")?;
    write(f.folder.join(".left-behind/env/pyvenv.cfg"), "keep")?;
    write(f.folder.join("clone/.git/HEAD"), "keep")?;
    write(f.folder.join("clone/env/pyvenv.cfg"), "keep")?;
    let outside = f.state.join("outside");
    write(outside.join("env/pyvenv.cfg"), "keep")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, f.folder.join("linked"))?;

    let closed = f.jobs.close_worktree(&row(), || true).await?;
    assert_eq!(closed["scratch"], json!({"caches":4, "checkouts":1}));
    for gone in ["app", "suite", "venv", "objects", "tmp-pytest", "dirty/env"] {
        assert!(!f.folder.join(gone).exists(), "{gone}");
    }
    for kept in [
        "notes.md",
        ".left-behind/env/pyvenv.cfg",
        "clone/env/pyvenv.cfg",
        "dirty/node_modules/kept",
        "local/private/note",
    ] {
        assert!(f.folder.join(kept).is_file(), "{kept}");
    }
    assert_eq!(fs::read_to_string(dirty.join("tracked"))?, "unsaved");
    assert!(outside.join("env/pyvenv.cfg").is_file());
    Ok(())
}

#[tokio::test]
async fn scratch_waits_for_other_checkouts_and_outside_folders_are_left_alone() -> Result<()> {
    let f = Fixture::attached().await?;
    let second = json!({"repo":"demo/project", "task_id":"second", "link_id":"other",
        "branch":"beside", "path":"tasks/first/other"});
    let third = json!({"repo":"demo/project", "task_id":"third", "link_id":"third",
        "branch":"third", "path":"work/third/app"});
    for input in [&second, &third] {
        f.jobs.worktree("add", input).await?;
    }
    let venv = f.folder.join("venv/pyvenv.cfg");
    let outside = f.state.join("workspace/work/third/venv/pyvenv.cfg");
    write(venv.clone(), "")?;
    write(outside.clone(), "")?;
    let none = json!({"caches":0, "checkouts":0});
    let closed = f.jobs.close_worktree(&row(), || true).await?;
    assert_eq!(
        (&closed["state"], &closed["scratch"]),
        (&json!("removed"), &none)
    );
    assert!(venv.is_file());
    let closed = f.jobs.close_worktree(&third, || true).await?;
    assert_eq!(
        (&closed["state"], &closed["scratch"]),
        (&json!("removed"), &none)
    );
    assert!(outside.is_file());
    let closed = f.jobs.close_worktree(&second, || true).await?;
    assert_eq!(closed["scratch"]["caches"], 1);
    assert!(!f.folder.exists());
    Ok(())
}

#[tokio::test]
async fn a_reserved_checkout_reports_each_phase_and_resumes_after_a_lost_report() -> Result<()> {
    for lost in 0..=PHASES.len() {
        let f = Fixture::new().await?;
        let (mut reports, first) = f.prepare(&recorded(None, "cat tracked"), lost).await;
        assert_eq!(phases(&reports), PHASES[..lost]);
        if lost < PHASES.len() {
            assert!(first.is_err());
            assert_eq!(f.tree.exists(), lost > 0);
            // Setup already finished when only the last report was lost.
            let setup = if lost == 3 { "false" } else { "cat tracked" };
            let input = recorded(reports.last(), setup);
            let (rest, second) = f.prepare(&input, usize::MAX).await;
            assert_eq!(second?["state"], "present");
            reports.extend(rest);
        } else {
            assert_eq!(first?["state"], "present");
        }
        assert_eq!(phases(&reports), PHASES, "report {lost}");
        let head = git(&f.tree, &["rev-parse", "HEAD"])?;
        for (at, report) in reports.iter().enumerate() {
            assert_eq!(report["expected_head"], head);
            assert_eq!(report["setup_pending"], at < 3);
            assert_eq!(report["state"], if at < 3 { "pending" } else { "present" });
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_setup_is_recorded_once_and_waits_for_an_explicit_retry() -> Result<()> {
    let f = Fixture::new().await?;
    let (reports, result) = f.prepare(&recorded(None, "false"), usize::MAX).await;
    assert!(result.is_err());
    assert_eq!(phases(&reports)[2..], ["setup_running", "setup_failed"]);
    assert_eq!(reports[3]["setup_pending"], true);
    fs::write(f.tree.join("tracked"), "repair")?;

    let (again, result) = f
        .prepare(&recorded(reports.last(), "true"), usize::MAX)
        .await;
    assert!(result.is_err() && again.is_empty());
    let mut retry = row();
    retry["setup_command"] = json!("true");
    let done = f.jobs.worktree("setup", &retry).await?;
    assert_eq!(done["state"], "present");
    assert_eq!(done["setup_pending"], false);
    assert_eq!(fs::read_to_string(f.tree.join("tracked"))?, "repair");
    Ok(())
}

#[tokio::test]
async fn a_reservation_refuses_low_space_occupied_paths_and_edits_before_setup() -> Result<()> {
    let f = Fixture::new().await?;
    let mut low = recorded(None, "true");
    low["free_bytes"] = json!(1024);
    let (reports, result) = f.prepare(&low, usize::MAX).await;
    assert!(result.is_err() && reports.is_empty());
    write(f.tree.join("note"), "someone's file")?;
    let (reports, result) = f.prepare(&recorded(None, "true"), usize::MAX).await;
    assert!(result.is_err() && reports.is_empty());
    assert!(!f.state.join("links/link.json").exists());
    fs::remove_dir_all(&f.tree)?;

    let (reports, result) = f.prepare(&recorded(None, "true"), 1).await;
    assert!(result.is_err());
    fs::write(f.tree.join("tracked"), "early edit")?;
    let (rest, result) = f
        .prepare(&recorded(reports.last(), "true"), usize::MAX)
        .await;
    assert!(result.is_err());
    assert_eq!(phases(&rest), ["checkout_ready"]);
    assert_eq!(fs::read_to_string(f.tree.join("tracked"))?, "early edit");
    Ok(())
}

#[tokio::test]
async fn only_a_whole_checkout_loses_its_stale_creation_lock() -> Result<()> {
    let f = Fixture::new().await?;
    let session = json!({"repo":"demo/project", "task_id":"chat"});
    let opened = f.jobs.worktree("session_open", &session).await?;
    let tree = f
        .state
        .join("workspace")
        .join(opened["workspace_path"].as_str().expect("session path"));
    let admin = admin(&tree)?;
    let (lock, index) = (admin.join("locked"), admin.join("index"));

    fs::write(&lock, "initializing\n")?;
    let bytes = fs::read(&index)?;
    fs::remove_file(&index)?;
    assert!(f.jobs.worktree("session_open", &session).await.is_err());
    assert!(lock.is_file() && !index.exists());
    fs::write(&index, bytes)?;
    fs::write(admin.join("index.lock"), "")?;
    assert!(f.jobs.worktree("session_open", &session).await.is_err());
    assert!(lock.is_file());
    fs::remove_file(admin.join("index.lock"))?;
    f.jobs.worktree("session_open", &session).await?;
    assert!(!lock.exists());

    // Someone's own lock blocks parking and stays.
    fs::write(&lock, "in use")?;
    f.jobs.worktree("session_open", &session).await?;
    assert!(f.jobs.worktree("session_park", &session).await.is_err());
    assert_eq!(fs::read_to_string(&lock)?, "in use");
    fs::write(&lock, "initializing")?;
    let parked = f.jobs.worktree("session_park", &session).await?;
    assert_eq!(parked["state"], "parked");
    Ok(())
}

#[tokio::test]
async fn closing_unlocks_a_whole_checkout_and_respects_a_persons_lock() -> Result<()> {
    let f = Fixture::attached().await?;
    let lock = admin(&f.tree)?.join("locked");
    fs::write(&lock, "in use")?;
    assert!(f.jobs.close_worktree(&row(), || true).await.is_err());
    assert_eq!(fs::read_to_string(&lock)?, "in use");
    fs::write(&lock, "initializing")?;
    let closed = f.jobs.close_worktree(&row(), || true).await?;
    assert_eq!(closed["state"], "removed");
    assert!(!f.tree.exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_pipe_in_place_of_the_lock_never_delays_a_session() -> Result<()> {
    let f = Fixture::new().await?;
    let session = json!({"repo":"demo/project", "task_id":"chat"});
    let opened = f.jobs.worktree("session_open", &session).await?;
    let path = opened["workspace_path"].as_str().expect("session path");
    let lock = admin(&f.state.join("workspace").join(path))?.join("locked");
    let made = Command::new("mkfifo").arg(&lock).status()?;
    ensure!(made.success(), "fixture pipe failed");
    let reopened = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        f.jobs.worktree("session_open", &session),
    )
    .await??;
    assert_eq!(reopened["state"], "present");
    Ok(())
}

mod managed {
    use super::*;
    use axum::{
        Json, Router,
        body::Bytes,
        extract::State,
        http::{Method, StatusCode, Uri},
        response::{IntoResponse, Response},
    };
    use runner_rust::{state::Config, supervisor};
    use std::{
        future::pending,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tokio::{net::TcpListener, time::timeout};

    #[derive(Default)]
    struct Hub {
        action: &'static str,
        reads: usize,
        reopen: bool,
        reject: bool,
        accepted: Vec<Value>,
        refused: Option<Value>,
        progress: Option<Value>,
    }

    type Shared = Arc<Mutex<Hub>>;

    async fn call(
        State(shared): State<Shared>,
        method: Method,
        uri: Uri,
        bytes: Bytes,
    ) -> Response {
        let mut hub = shared.lock().unwrap();
        let body = match uri.path() {
            "/api/v2/runners/desired" | "/api/v2/config" => json!({}),
            "/api/v2/runners/assignments" => json!([]),
            "/api/v2/jobs/claim" => json!({"attempt":null}),
            "/api/v2/runner-subscription-refreshes" => json!({"refreshes":[]}),
            "/api/v2/runner-browser-commands" => json!({"commands":[]}),
            "/api/v2/runners/heartbeat" => {
                let action = std::mem::take(&mut hub.action);
                if action.is_empty() {
                    json!({})
                } else {
                    json!({"worktree_actions":[{"action":action,"link_id":"link"}]})
                }
            }
            "/api/v2/runners/me/worktrees" => {
                assert_eq!(method, Method::GET);
                hub.reads += 1;
                let closing = hub
                    .progress
                    .as_ref()
                    .is_some_and(|r| r["checkout_state"] == "ready");
                let mut link = recorded(hub.progress.as_ref(), "cat tracked");
                link.as_object_mut().unwrap().remove("link_id");
                link["id"] = json!("link");
                link["owner"] = json!("bot:demo");
                link["task_status"] = json!(if closing && !(hub.reopen && hub.reads >= 3) {
                    "closed"
                } else {
                    "open"
                });
                json!({"worktrees":[link]})
            }
            "/api/v2/tasks/first/links/link" => {
                assert_eq!(method, Method::PATCH);
                let report: Value = serde_json::from_slice(&bytes).unwrap();
                if hub.reject && report["checkout_state"] == "checkout_ready" {
                    hub.refused = Some(report);
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if report.get("checkout_state").is_some() {
                    hub.progress = Some(report.clone());
                }
                hub.accepted.push(report);
                json!({})
            }
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        Json(body).into_response()
    }

    async fn run(f: &Fixture, shared: &Shared, action: &'static str) -> Result<()> {
        {
            let mut hub = shared.lock().unwrap();
            hub.action = action;
            hub.reads = 0;
        }
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let path = f._root.path().join("runner.json");
        fs::write(&path,json!({"synthetic":true,"capacity":1,"url":format!("http://{}",listener.local_addr()?)}).to_string())?;
        let app = Router::new().fallback(call).with_state(shared.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = timeout(
            Duration::from_secs(30),
            supervisor::run(Config::open(&path)?, true, pending()),
        )
        .await;
        server.abort();
        result??;
        Ok(())
    }

    #[tokio::test]
    async fn heartbeat_reports_checkout_phases_across_a_refused_patch() -> Result<()> {
        let f = Fixture::new().await?;
        let hub = Shared::default();
        hub.lock().unwrap().reject = true;
        run(&f, &hub, "prepare").await?;
        {
            let mut state = hub.lock().unwrap();
            assert_eq!(phases(&state.accepted), ["initializing"]);
            assert!(state.refused.is_some());
            state.reject = false;
        }
        run(&f, &hub, "prepare").await?;
        let state = hub.lock().unwrap();
        assert_eq!(phases(&state.accepted), PHASES);
        assert_eq!(state.refused.as_ref(), state.accepted.get(1));
        for (index, r) in state.accepted.iter().enumerate() {
            assert_eq!(r.as_object().unwrap().len(), 6);
            assert_eq!(r["setup_pending"], index != 3);
            assert_eq!(r["state"], if index == 3 { "present" } else { "pending" });
            assert!(
                r["expected_head"].is_string()
                    && r["expected_base"].is_string()
                    && r["checkout_target"].is_string()
            );
        }
        assert_eq!(fs::read(f.tree.join("tracked"))?, b"initial");
        Ok(())
    }

    #[tokio::test]
    async fn heartbeat_rechecks_closure_after_wip_and_before_removing_a_task() -> Result<()> {
        let f = Fixture::new().await?;
        let hub = Shared::default();
        run(&f, &hub, "prepare").await?;
        fs::write(f.tree.join("draft"), b"save before asking again")?;
        hub.lock().unwrap().reopen = true;
        run(&f, &hub, "remove").await?;
        {
            let mut state = hub.lock().unwrap();
            assert_eq!(state.reads, 3);
            assert_eq!(state.accepted.len(), 4);
            assert_eq!(fs::read(f.tree.join("draft"))?, b"save before asking again");
            assert!(git(&f.tree, &["status", "--porcelain"])?.is_empty());
            state.reopen = false;
        }
        run(&f, &hub, "remove").await?;
        assert!(!f.tree.exists());
        assert_eq!(
            hub.lock().unwrap().accepted.last(),
            Some(&json!({"state":"removed","setup_pending":false,"cleanup":true}))
        );
        Ok(())
    }
}
