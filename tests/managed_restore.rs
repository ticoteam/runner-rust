//! Restore and release a task's checkout through the supervisor's heartbeat.
//! The hub is a loopback fixture and every repository is disposable.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use runner_rust::{jobs::Jobs, state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    fs,
    future::pending,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

type Change = fn(&mut Vec<Value>);

#[derive(Default)]
struct Hub {
    action: Value,
    links: Vec<Value>,
    /// Applied just before the link list is read for the given time.
    change: Option<(usize, Change)>,
    reads: usize,
    /// Answer the next report with this instead of accepting it.
    refuse: Option<(u16, &'static str)>,
    refused: Vec<Value>,
    accepted: Vec<Value>,
}

type Shared = Arc<Mutex<Hub>>;

fn set_detail(link: &mut Value, field: &str, value: Value) {
    let mut detail: Value = serde_json::from_str(link["detail_json"].as_str().unwrap()).unwrap();
    detail[field] = value;
    link["detail_json"] = json!(detail.to_string());
}

async fn call(State(shared): State<Shared>, method: Method, uri: Uri, bytes: Bytes) -> Response {
    let mut hub = shared.lock().unwrap();
    let body = match uri.path() {
        "/api/v2/runners/desired" | "/api/v2/config" => json!({}),
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runner-subscription-refreshes" => json!({"refreshes":[]}),
        "/api/v2/runner-browser-commands" => json!({"commands":[]}),
        "/api/v2/runners/heartbeat" => match hub.action.take() {
            Value::Null => json!({}),
            action => json!({"worktree_actions":[action]}),
        },
        "/api/v2/runners/me/worktrees" => {
            assert_eq!(method, Method::GET);
            hub.reads += 1;
            if let Some((at, change)) = hub.change
                && at == hub.reads
            {
                change(&mut hub.links);
            }
            json!({"worktrees":hub.links})
        }
        "/api/v2/tasks/first/links/link" => {
            assert_eq!(method, Method::PATCH);
            let report: Value = serde_json::from_slice(&bytes).unwrap();
            if let Some((status, detail)) = hub.refuse.take() {
                hub.refused.push(report);
                let body = json!({"error":{"code":"fixture","detail":detail}});
                return (StatusCode::from_u16(status).unwrap(), Json(body)).into_response();
            }
            for (field, value) in report.as_object().unwrap() {
                if field == "state" {
                    hub.links[0]["state"] = value.clone();
                } else {
                    set_detail(&mut hub.links[0], field, value.clone());
                }
            }
            hub.accepted.push(report);
            json!({})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(body).into_response()
}

fn command(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    Ok(Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()?)
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = command(dir, args)?;
    ensure!(
        output.status.success(),
        "fixture git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn local() -> Value {
    json!({"repo":"demo/project","task_id":"first","link_id":"link",
        "branch":"topic","path":"tasks/first/app"})
}

fn link(state: &str, detail: Value) -> Value {
    json!({"id":"link","task_id":"first","repo":"demo/project","branch":"topic",
        "path":"tasks/first/app","owner":"bot:demo","task_status":"open",
        "bot_state":"active","state":state,"detail_json":detail.to_string()})
}

/// The action as the hub sends it, with the link's identity repeated.
fn action(kind: &str) -> Value {
    json!({"action":kind,"link_id":"link","task_id":"first","repo":"demo/project",
        "branch":"topic","path":"tasks/first/app","owner":"bot:demo","task_closed":false})
}

fn release() -> Value {
    let mut action = action("remove");
    action["release"] = json!(true);
    action
}

struct Fixture {
    root: tempfile::TempDir,
    jobs: Jobs,
    tree: PathBuf,
    base: PathBuf,
    source: PathBuf,
    hub: Shared,
}

impl Fixture {
    /// A checkout with one commit that exists only on its task branch.
    async fn new(row: Value) -> Result<Self> {
        let fixture = Self::empty(row)?;
        let mut input = local();
        for (operation, body) in [
            ("seed", "initial"),
            ("sync", ""),
            ("add", ""),
            ("commit", "task work"),
        ] {
            input["files"] = json!({"tracked":body});
            fixture.jobs.worktree(operation, &input).await?;
        }
        Ok(fixture)
    }

    fn empty(row: Value) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let store = root.path().join("runner-state");
        fs::create_dir(&store)?;
        let jobs = Jobs::new(&store)?;
        let state = store.canonicalize()?.join("jobs");
        let hub = Shared::default();
        hub.lock().unwrap().links = vec![row];
        Ok(Self {
            root,
            jobs,
            tree: state.join("workspace/tasks/first/app"),
            base: state.join("workspace/repos/demo__project"),
            source: state.join("sources/demo__project"),
            hub,
        })
    }

    /// The same checkout after its task closed and cleanup removed it.
    async fn removed(row: Value) -> Result<(Self, String)> {
        let f = Self::new(row).await?;
        let head = git(&f.tree, &["rev-parse", "HEAD"])?;
        f.jobs.worktree("remove", &local()).await?;
        ensure!(!f.tree.exists(), "fixture checkout remains");
        Ok((f, head))
    }

    /// One pass of the real supervisor, whose heartbeat gets `action`.
    async fn run(&self, action: Value) -> Result<()> {
        {
            let mut hub = self.hub.lock().unwrap();
            hub.action = action;
            hub.reads = 0;
        }
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let path = self.root.path().join("runner.json");
        let url = format!("http://{}", listener.local_addr()?);
        fs::write(
            &path,
            json!({"synthetic":true,"capacity":1,"url":url}).to_string(),
        )?;
        let app = Router::new().fallback(call).with_state(self.hub.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = timeout(
            Duration::from_secs(30),
            supervisor::run(Config::open(&path)?, true, pending()),
        )
        .await;
        server.abort();
        result??;
        let hub = self.hub.lock().unwrap();
        ensure!(hub.action.is_null(), "heartbeat never took the action");
        ensure!(hub.reads > 0, "action never read the current link");
        Ok(())
    }

    fn accepted(&self) -> Vec<Value> {
        self.hub.lock().unwrap().accepted.clone()
    }

    fn kept(&self) -> Result<Vec<String>> {
        let holder = self.tree.with_file_name(".left-behind");
        if !holder.exists() {
            return Ok(vec![]);
        }
        fs::read_dir(holder)?
            .map(|entry| Ok(entry?.file_name().into_string().unwrap()))
            .collect()
    }

    /// Publish the task branch the way a push to the source would.
    fn publish(&self) -> Result<()> {
        let base = self.base.to_str().unwrap();
        git(
            &self.source,
            &["fetch", "--no-write-fetch-head", base, "+topic:topic"],
        )?;
        Ok(())
    }
}

fn phases(reports: &[Value]) -> Vec<&str> {
    reports
        .iter()
        .map(|report| report["checkout_state"].as_str().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn a_reopened_task_reports_its_restored_checkout_and_prepare_finishes_it() -> Result<()> {
    // The removed link still shows how far its earlier checkout got.
    let mut row = link("removed", json!({"checkout_state":"ready"}));
    row["setup_command"] = json!("cat tracked");
    let (f, head) = Fixture::removed(row).await?;
    fs::create_dir_all(&f.tree)?;
    fs::write(f.tree.join("run.log"), b"turn 1\n\0tail")?;

    f.run(action("restore")).await?;
    let kept = f.kept()?;
    assert_eq!(kept.len(), 1, "{kept:?}");
    let first = f.accepted();
    assert_eq!(first.len(), 1);
    let report = &first[0];
    assert_eq!(report.as_object().unwrap().len(), 8);
    assert_eq!(report["state"], "pending");
    assert_eq!(report["checkout_state"], "checkout_ready");
    assert_eq!(report["setup_pending"], true);
    assert_eq!(report["cleanup"], false);
    assert_eq!(report["expected_head"], head);
    assert_eq!(report["checkout_target"], head);
    assert!(report["expected_base"].is_string());
    assert_eq!(
        report["restore_source"],
        format!("Kept earlier files in .left-behind/{}", kept[0])
    );
    let moved = f.tree.with_file_name(".left-behind").join(&kept[0]);
    assert_eq!(fs::read(moved.join("run.log"))?, b"turn 1\n\0tail");
    assert_eq!(fs::read(f.tree.join("tracked"))?, b"task work");
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);
    assert_eq!(git(&f.tree, &["symbolic-ref", "--short", "HEAD"])?, "topic");

    // A repeat of the same action would undo the progress just reported.
    f.run(action("restore")).await?;
    assert_eq!(f.accepted(), first);

    f.run(action("prepare")).await?;
    let reports = f.accepted();
    assert_eq!(
        phases(&reports),
        ["checkout_ready", "setup_running", "ready"]
    );
    assert_eq!(reports[2]["state"], "present");
    assert_eq!(reports[2]["setup_pending"], false);
    assert_eq!(reports[2]["expected_head"], head);
    Ok(())
}

#[tokio::test]
async fn a_refused_restore_report_is_sent_again_without_moving_the_checkout() -> Result<()> {
    let (f, head) = Fixture::removed(link("removed", json!({}))).await?;
    fs::create_dir_all(&f.tree)?;
    fs::write(f.tree.join("run.log"), "kept")?;
    f.hub.lock().unwrap().refuse = Some((503, "busy"));
    f.run(action("restore")).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);
    fs::write(f.tree.join("draft"), "written before the retry")?;

    f.run(action("restore")).await?;
    assert_eq!(f.accepted(), f.hub.lock().unwrap().refused);
    assert_eq!(f.accepted().len(), 1);
    assert_eq!(f.kept()?.len(), 1);
    assert_eq!(
        fs::read_to_string(f.tree.join("draft"))?,
        "written before the retry"
    );
    Ok(())
}

// A measurement job suppresses raw error chains. Keep this outer context
// limited to the operation and the caller's line in this fixture.
#[track_caller]
fn step<T, E>(label: &'static str, result: std::result::Result<T, E>) -> Result<T>
where
    std::result::Result<T, E>: Context<T, E>,
{
    let line = std::panic::Location::caller().line();
    result.with_context(|| format!("managed restore {label} at tests/managed_restore.rs:{line}"))
}

#[tokio::test]
async fn a_restore_defers_even_a_failing_setup_until_prepare() -> Result<()> {
    let mut row = link("removed", json!({}));
    row["setup_command"] = json!("false");
    let (f, head) = step("fixture", Fixture::removed(row).await)?;
    step("create", fs::create_dir_all(&f.tree))?;
    step("write", fs::write(f.tree.join("run.log"), "kept"))?;
    step("restore", f.run(action("restore")).await)?;
    let reports = f.accepted();
    assert_eq!(phases(&reports), ["checkout_ready"]);
    assert_eq!(reports[0]["state"], "pending");
    assert_eq!(reports[0]["expected_head"], head);
    assert_eq!(
        reports[0]["restore_source"],
        format!("Kept earlier files in .left-behind/{}", f.kept()?[0])
    );

    f.hub.lock().unwrap().links[0]["setup_command"] = json!("cat tracked");
    step("prepare", f.run(action("prepare")).await)?;
    assert_eq!(
        phases(&f.accepted()),
        ["checkout_ready", "setup_running", "ready"]
    );
    Ok(())
}

#[tokio::test]
async fn an_older_hub_hears_of_a_restore_without_checkout_records() -> Result<()> {
    let (f, _) = Fixture::removed(link("removed", json!({}))).await?;
    f.hub.lock().unwrap().refuse =
        Some((422, "body.checkout_state: Extra inputs are not permitted"));
    f.run(action("restore")).await?;
    assert_eq!(f.hub.lock().unwrap().refused.len(), 1);
    assert_eq!(
        f.accepted(),
        [json!({"state":"present","cleanup":false,"setup_pending":true})]
    );
    assert!(f.tree.is_dir());
    Ok(())
}

#[tokio::test]
async fn stale_or_ambiguous_links_restore_nothing() -> Result<()> {
    let (f, _) = Fixture::removed(link("removed", json!({}))).await?;
    let cases: [(&str, Change); 9] = [
        ("closed", |links| links[0]["task_status"] = json!("done")),
        ("archived", |links| {
            links[0]["bot_state"] = json!("archived");
        }),
        ("deleted", |links| {
            set_detail(&mut links[0], "delete_requested", json!(true));
        }),
        ("moved away", |links| {
            set_detail(&mut links[0], "left_behind", json!(true));
        }),
        ("listed twice", |links| links.push(links[0].clone())),
        ("gone", |links| links.clear()),
        ("another branch", |links| {
            links[0]["branch"] = json!("other");
        }),
        ("already present", |links| {
            links[0]["state"] = json!("present");
        }),
        ("already in setup", |links| {
            links[0]["state"] = json!("pending");
            set_detail(&mut links[0], "checkout_state", json!("setup_running"));
        }),
    ];
    for (name, change) in cases {
        {
            let mut hub = f.hub.lock().unwrap();
            hub.links = vec![link("removed", json!({}))];
            hub.change = Some((1, change));
        }
        f.run(action("restore")).await?;
        assert!(f.accepted().is_empty(), "{name}");
        assert!(!f.tree.exists(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn a_link_changed_during_a_restore_never_gets_the_old_proof() -> Result<()> {
    let (f, head) = Fixture::removed(link("removed", json!({}))).await?;
    f.hub.lock().unwrap().change = Some((2, |links| {
        links[0]["path"] = json!("tasks/first/elsewhere");
    }));
    f.run(action("restore")).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);

    // A task that merely closed again still learns that the files are back.
    {
        let mut hub = f.hub.lock().unwrap();
        hub.links = vec![link("removed", json!({}))];
        hub.change = Some((2, |links| links[0]["task_status"] = json!("closed")));
    }
    f.run(action("restore")).await?;
    assert_eq!(phases(&f.accepted()), ["checkout_ready"]);
    Ok(())
}

#[tokio::test]
async fn a_release_keeps_unpublished_work_and_frees_the_checkout_once_pushed() -> Result<()> {
    let f = Fixture::new(link("present", json!({"release_requested":true}))).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    f.run(release()).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(fs::read(f.tree.join("tracked"))?, b"task work");

    f.publish()?;
    fs::write(f.tree.join("draft"), "unsaved")?;
    f.run(release()).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(fs::read_to_string(f.tree.join("draft"))?, "unsaved");

    fs::remove_file(f.tree.join("draft"))?;
    let notes = f.tree.with_file_name("notes.md");
    fs::write(&notes, "keep")?;
    f.run(release()).await?;
    assert!(!f.tree.exists());
    assert!(notes.is_file());
    assert_eq!(
        f.accepted(),
        [json!({"state":"removed","cleanup":true,"setup_pending":false})]
    );
    // Nothing was committed on behalf of a task that is still open.
    assert_eq!(git(&f.base, &["rev-parse", "topic"])?, head);
    Ok(())
}

#[tokio::test]
async fn a_release_never_aborts_a_merge() -> Result<()> {
    let f = Fixture::new(link("present", json!({"release_requested":true}))).await?;
    f.publish()?;
    // Tracking would write to the sealed repository configuration.
    git(&f.tree, &["branch", "--no-track", "other", "origin/main"])?;
    git(&f.tree, &["checkout", "-q", "other"])?;
    fs::write(f.tree.join("tracked"), "other work")?;
    git(&f.tree, &["commit", "-qam", "Other"])?;
    git(&f.tree, &["checkout", "-q", "topic"])?;
    assert!(!command(&f.tree, &["merge", "other"])?.status.success());
    f.run(release()).await?;
    assert!(f.accepted().is_empty());
    git(&f.tree, &["rev-parse", "--verify", "MERGE_HEAD"])?;
    assert!(fs::read_to_string(f.tree.join("tracked"))?.contains("<<<<<<< "));
    Ok(())
}

#[tokio::test]
async fn a_release_needs_a_request_that_still_stands() -> Result<()> {
    let f = Fixture::new(link("present", json!({}))).await?;
    f.publish()?;
    let request = || link("present", json!({"release_requested":true}));
    let withdrawn: Change = |links| set_detail(&mut links[0], "release_requested", json!(false));
    let cases: [(&str, usize, Change); 8] = [
        ("never asked", 1, withdrawn),
        ("withdrawn during the check", 2, withdrawn),
        ("withdrawn before removal", 3, withdrawn),
        ("closed before removal", 3, |links| {
            links[0]["task_status"] = json!("closed")
        }),
        ("listed twice during the check", 2, |links| {
            links.push(links[0].clone());
        }),
        ("moved during the check", 2, |links| {
            links[0]["path"] = json!("tasks/first/elsewhere");
        }),
        ("handed over during the check", 2, |links| {
            links[0]["owner"] = json!("bot:other");
        }),
        ("left behind during the check", 2, |links| {
            set_detail(&mut links[0], "left_behind", json!(true));
        }),
    ];
    for (name, at, change) in cases {
        {
            let mut hub = f.hub.lock().unwrap();
            hub.links = vec![request()];
            hub.change = Some((at, change));
        }
        f.run(release()).await?;
        assert!(f.accepted().is_empty(), "{name}");
        assert!(f.tree.is_dir(), "{name}");
        assert_eq!(f.hub.lock().unwrap().reads, at, "{name}");
    }
    // The link asks for a release, but this action is an ordinary removal.
    {
        let mut hub = f.hub.lock().unwrap();
        hub.links = vec![request()];
        hub.change = None;
    }
    f.run(action("remove")).await?;
    assert!(f.tree.is_dir());
    f.run(release()).await?;
    assert!(!f.tree.exists());
    assert_eq!(f.accepted().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_moved_bot_publishes_its_commits_and_keeps_drafts_only_in_wip() -> Result<()> {
    let f = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    let main = git(&f.source, &["rev-parse", "refs/heads/main"])?;
    git(&f.source, &["update-ref", "refs/heads/topic", &main])?;
    fs::write(f.tree.join("untracked.txt"), "untracked work\n")?;

    f.run(action("remove")).await?;
    assert!(!f.tree.exists());
    assert!(f.kept()?.is_empty());
    assert_eq!(git(&f.source, &["rev-parse", "refs/heads/topic"])?, head);
    assert_eq!(git(&f.source, &["rev-parse", "refs/heads/main"])?, main);
    let wip = git(&f.source, &["rev-parse", "refs/heads/wip/link"])?;
    assert_eq!(
        git(&f.source, &["rev-list", "--parents", "-n", "1", &wip])?,
        format!("{wip} {head}")
    );
    assert_eq!(
        git(&f.source, &["diff", "--name-only", &head, &wip])?,
        "untracked.txt"
    );
    assert_eq!(
        git(&f.source, &["show", &format!("{wip}:untracked.txt")])?,
        "untracked work"
    );
    assert_eq!(
        f.accepted(),
        [json!({"state":"removed","cleanup":true,"setup_pending":false})]
    );
    Ok(())
}

#[tokio::test]
async fn a_changed_destination_keeps_the_checkout_and_never_promotes_a_snapshot() -> Result<()> {
    let f = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    fs::write(f.tree.join("tracked"), "index draft")?;
    git(&f.tree, &["add", "tracked"])?;
    fs::write(f.tree.join("tracked"), "working draft")?;
    // First list, check under lock, then the check after the WIP save.
    f.hub.lock().unwrap().change = Some((3, |rows| {
        set_detail(&mut rows[0], "left_behind", json!("r3"));
    }));
    f.run(action("remove")).await?;
    assert!(f.accepted().is_empty());
    assert!(f.tree.exists());
    assert!(
        !command(&f.source, &["rev-parse", "--verify", "refs/heads/topic"])?
            .status
            .success()
    );
    let copy = "refs/heads/wip/link";
    let wip = git(&f.source, &["rev-parse", copy])?;
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, wip);
    assert_eq!(
        git(&f.source, &["show", &format!("{copy}^:tracked")])?,
        "index draft"
    );
    assert_eq!(
        git(&f.source, &["show", &format!("{copy}:tracked")])?,
        "working draft"
    );
    f.run(action("remove")).await?;
    assert!(!f.tree.exists());
    assert_eq!(git(&f.source, &["rev-parse", "refs/heads/topic"])?, head);
    assert_eq!(git(&f.source, &["rev-parse", copy])?, wip);
    Ok(())
}

#[tokio::test]
async fn a_moved_bot_preserves_a_refused_amendment_without_overwriting_topic() -> Result<()> {
    let f = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    f.publish()?;
    let topic = "refs/heads/topic";
    let old = git(&f.source, &["rev-parse", topic])?;
    fs::write(f.tree.join("tracked"), "replacement")?;
    git(&f.tree, &["commit", "--amend", "-qam", "replacement"])?;
    let new = git(&f.tree, &["rev-parse", "HEAD"])?;
    assert_ne!(old, new);
    assert_eq!(
        command(&f.tree, &["merge-base", "--is-ancestor", &old, &new])?
            .status
            .code(),
        Some(1)
    );
    f.run(action("remove")).await?;
    assert!(!f.tree.exists());
    assert_eq!(git(&f.source, &["rev-parse", topic])?, old);
    assert_eq!(git(&f.source, &["rev-parse", "refs/heads/wip/link"])?, new);
    assert_eq!(f.accepted()[0]["state"], "removed");
    Ok(())
}

#[tokio::test]
async fn a_moved_bot_keeps_every_draft_when_the_wip_destination_is_occupied() -> Result<()> {
    let f = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    let wip = "refs/heads/wip/link";
    let other = git(
        &f.source,
        &[
            "commit-tree",
            "main^{tree}",
            "-p",
            "main",
            "-m",
            "elsewhere",
        ],
    )?;
    git(&f.source, &["update-ref", wip, &other])?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    let drafts: [(&str, &[u8]); 4] = [
        (".gitignore", b"scratch.txt\n"),
        ("tracked", b"unfinished"),
        ("new", b"untracked\0bytes"),
        ("scratch.txt", b"ignored work"),
    ];
    for (name, bytes) in drafts {
        fs::write(f.tree.join(name), bytes)?;
    }
    git(&f.tree, &["check-ignore", "-q", "scratch.txt"])?;
    f.run(action("remove")).await?;
    assert!(f.accepted().is_empty());
    for (name, bytes) in drafts {
        assert_eq!(fs::read(f.tree.join(name))?, bytes, "{name}");
    }
    assert!(f.kept()?.is_empty());
    git(&f.tree, &["merge-base", "--is-ancestor", &head, "HEAD"])?;
    assert_eq!(git(&f.source, &["rev-parse", wip])?, other);
    assert!(
        !command(&f.source, &["rev-parse", "--verify", "refs/heads/topic"])?
            .status
            .success()
    );
    // The removal reached the conflicting WIP write, after both drafts
    // were included in a local commit.
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD^"])?, head);
    assert!(git(&f.tree, &["status", "--porcelain"])?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_queued_link_recovers_the_draft_in_an_independent_workspace() -> Result<()> {
    let old = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    let published = git(&old.source, &["rev-parse", "main"])?;
    fs::write(old.tree.join(".gitignore"), "local.log\n")?;
    git(&old.tree, &["add", ".gitignore"])?;
    git(&old.tree, &["commit", "-qm", "ignore local log"])?;
    let committed = git(&old.tree, &["rev-parse", "HEAD"])?;
    fs::write(old.tree.join("local.log"), b"stay here")?;
    fs::write(old.tree.join("loose"), b"carry this\0draft")?;
    old.run(action("remove")).await?;
    assert!(!old.tree.exists());
    let kept = old.kept()?;
    assert_eq!(kept.len(), 1);
    let parked = old.tree.with_file_name(".left-behind").join(&kept[0]);
    assert_eq!(fs::read(parked.join("local.log"))?, b"stay here");
    let saved = git(&old.source, &["rev-parse", "refs/heads/wip/link"])?;
    assert_eq!(
        git(&old.source, &["rev-parse", "refs/heads/topic"])?,
        committed
    );

    // The second fixture receives only the three public refs and the
    // queued link. It shares no worktree, local marker or runner state.
    let new = Fixture::empty(link(
        "pending",
        json!({
            "checkout_state":"queued", "setup_pending":true,
            "recovery":{"branch":"topic","published_head":published,
                        "published_heads":[published],"fallback_branch":"recovered"}
        }),
    ))?;
    let mut seed = local();
    seed["files"] = json!({"tracked":"initial"});
    new.jobs.worktree("seed", &seed).await?;
    let peer = old
        .source
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("invalid fixture path"))?;
    git(
        &new.source,
        &[
            "fetch",
            "--no-tags",
            peer,
            "main",
            "topic:topic",
            "wip/link:wip/link",
        ],
    )?;
    git(&new.source, &["reset", "--keep", &published])?;
    new.jobs.worktree("sync", &local()).await?;
    assert!(!new.tree.exists());
    drop(old);

    new.run(action("prepare")).await?;
    let reports = new.accepted();
    assert_eq!(
        phases(&reports),
        ["initializing", "checkout_ready", "setup_running", "ready"]
    );
    assert_eq!(reports[3]["expected_head"], saved);
    assert_eq!(git(&new.tree, &["rev-parse", "HEAD"])?, saved);
    assert_eq!(git(&new.tree, &["rev-parse", "HEAD^"])?, committed);
    assert_eq!(
        git(&new.tree, &["symbolic-ref", "--short", "HEAD"])?,
        "topic"
    );
    assert_eq!(fs::read(new.tree.join("tracked"))?, b"task work");
    assert_eq!(fs::read(new.tree.join("loose"))?, b"carry this\0draft");
    assert!(!new.tree.join("local.log").try_exists()?);
    Ok(())
}

#[tokio::test]
async fn a_moved_checkout_refuses_stale_actions_before_saving() -> Result<()> {
    let f = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    fs::write(f.tree.join("loose"), b"still here")?;
    for (key, value) in [
        ("left_behind", json!("r1")),
        ("task_id", json!("bot:first")),
        ("path", json!("bot:tasks/first/app")),
        ("release", json!(true)),
    ] {
        let mut stale = action("remove");
        stale[key] = value;
        f.run(stale).await?;
        assert!(f.accepted().is_empty(), "{key}");
        assert_eq!(fs::read(f.tree.join("loose"))?, b"still here");
        assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);
    }
    assert_eq!(
        git(
            &f.source,
            &["for-each-ref", "--format=%(refname)", "refs/heads"]
        )?,
        "refs/heads/main"
    );
    Ok(())
}

#[tokio::test]
async fn finished_moves_keep_commits_in_wip_and_never_advance_topic() -> Result<()> {
    for reason in ["task status", "task flag", "finished PRs", "archived"] {
        let mut row = link("present", json!({"left_behind":"r2"}));
        let mut remove = action("remove");
        match reason {
            "task status" => row["task_status"] = json!("closed"),
            "task flag" => remove["task_closed"] = json!(true),
            "finished PRs" => remove["prs_finished"] = json!(true),
            "archived" => set_detail(&mut row, "left_behind", json!("archived")),
            _ => unreachable!(),
        }
        let f = Fixture::new(row).await?;
        let head = git(&f.tree, &["rev-parse", "HEAD"])?;
        let main = git(&f.source, &["rev-parse", "main"])?;
        git(&f.source, &["update-ref", "refs/heads/topic", &main])?;
        f.run(remove).await?;
        assert!(!f.tree.exists(), "{reason}");
        assert_eq!(f.accepted()[0]["state"], "removed", "{reason}");
        assert_eq!(
            git(&f.source, &["rev-parse", "refs/heads/topic"])?,
            main,
            "{reason}"
        );
        assert_eq!(
            git(&f.source, &["rev-parse", "refs/heads/wip/link"])?,
            head,
            "{reason}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn finishing_the_task_during_a_move_withdraws_the_topic_push() -> Result<()> {
    let f = Fixture::new(link("present", json!({"left_behind":"r2"}))).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    let topic = "refs/heads/topic";
    let main = git(&f.source, &["rev-parse", "main"])?;
    git(&f.source, &["update-ref", topic, &main])?;
    fs::write(f.tree.join("draft"), b"last edits")?;
    f.hub.lock().unwrap().change = Some((3, |rows| {
        rows[0]["task_status"] = json!("closed");
    }));
    f.run(action("remove")).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(fs::read(f.tree.join("draft"))?, b"last edits");
    assert_eq!(git(&f.source, &["rev-parse", topic])?, main);
    let wip = git(&f.source, &["rev-parse", "refs/heads/wip/link"])?;
    assert_eq!(git(&f.source, &["rev-parse", &format!("{wip}^")])?, head);
    assert_eq!(
        git(&f.source, &["show", &format!("{wip}:draft")])?,
        "last edits"
    );

    let mut closed = action("remove");
    closed["task_closed"] = json!(true);
    f.run(closed).await?;
    assert_eq!(f.accepted()[0]["state"], "removed");
    assert!(!f.tree.exists());
    assert_eq!(git(&f.source, &["rev-parse", topic])?, main);
    assert_eq!(git(&f.source, &["rev-parse", "refs/heads/wip/link"])?, wip);
    Ok(())
}

#[tokio::test]
async fn release_checks_the_source_even_when_the_tracking_ref_matches() -> Result<()> {
    let f = Fixture::new(link("present", json!({"release_requested":true}))).await?;
    let head = git(&f.tree, &["rev-parse", "HEAD"])?;
    let commit = format!("{head}^{{commit}}");
    let tracking = "refs/remotes/origin/topic";
    git(&f.tree, &["update-ref", tracking, &head])?;
    assert_eq!(git(&f.tree, &["rev-parse", tracking])?, head);
    assert!(
        !command(&f.source, &["cat-file", "-e", &commit])?
            .status
            .success()
    );
    f.run(release()).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(fs::read(f.tree.join("tracked"))?, b"task work");
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);

    // Now even the source has the commit. The registration must still match.
    f.publish()?;
    git(&f.source, &["cat-file", "-e", &commit])?;
    git(&f.tree, &["switch", "--detach", &head])?;
    assert!(
        !command(&f.tree, &["symbolic-ref", "-q", "HEAD"])?
            .status
            .success()
    );
    f.run(release()).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(fs::read(f.tree.join("tracked"))?, b"task work");
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"])?, head);

    git(&f.tree, &["symbolic-ref", "HEAD", "refs/heads/unborn"])?;
    assert!(
        !command(&f.tree, &["rev-parse", "--verify", "HEAD"])?
            .status
            .success()
    );
    f.run(release()).await?;
    assert!(f.accepted().is_empty());
    assert_eq!(fs::read(f.tree.join("tracked"))?, b"task work");

    git(&f.tree, &["symbolic-ref", "HEAD", "refs/heads/topic"])?;
    f.run(release()).await?;
    assert!(!f.tree.exists());
    assert_eq!(
        f.accepted(),
        [json!({"state":"removed","cleanup":true,"setup_pending":false})]
    );
    assert_eq!(git(&f.base, &["rev-parse", "topic"])?, head);
    Ok(())
}
