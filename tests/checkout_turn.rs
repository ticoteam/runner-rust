//! Exercise one runner process so checkout changes can catch stale warm hosts.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{jobs::Jobs, state::Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

#[derive(Default)]
struct Hub {
    queue: VecDeque<Value>,
    maintenance: Option<fs::File>,
    places: Vec<Value>,
    complete: BTreeMap<String, Value>,
    starts: BTreeMap<String, Value>,
    events: BTreeMap<String, Vec<Value>>,
}

async fn reply(
    State(shared): State<Arc<Mutex<Hub>>>,
    Path(route): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = shared.lock().unwrap();
    let parts: Vec<_> = route.split('/').collect();
    Json(match parts.as_slice() {
        ["runners", "heartbeat"] => json!({"turns_at_once":1}),
        ["jobs", "claim"] => {
            let row = body["busy_lanes"]
                .as_array()
                .is_none_or(Vec::is_empty)
                .then(|| hub.queue.pop_front())
                .flatten();
            json!({"attempt":row})
        }
        ["attempts", "base", "start-place"] => {
            if body["waiting"] == "pre-start requirements" {
                hub.maintenance
                    .take()
                    .expect("first deferral")
                    .unlock()
                    .unwrap();
            }
            hub.places.push(body);
            json!({"reserved":true})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", id, "started"] => {
            hub.starts.insert((*id).into(), body);
            json!({"started":true})
        }
        ["attempts", id, "events"] => {
            let events = hub.events.entry((*id).into()).or_default();
            events.extend_from_slice(body["events"].as_array().unwrap());
            json!({"ack_seq":events.len()})
        }
        ["attempts", id, "complete"] => {
            hub.complete.insert((*id).into(), body);
            json!({"accepted":true})
        }
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        _ => json!({}),
    })
}

#[tokio::test]
async fn provider_uses_selected_directory_and_rejects_a_bad_registration_before_launch()
-> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let config = root.path().join("runner.json");
    fs::write(
        &config,
        json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
    )?;
    let store = Config::open(&config)?.store()?;
    let jobs = Jobs::new(&store.0)?;
    let tree = json!({"repo":"acme/demo","link_id":"link","task_id":"issue",
        "branch":"feature","path":"tasks/issue"});
    let seed = |text: &str| json!({"repo":"acme/demo","files":{"file":text}});
    jobs.worktree("seed", &seed("original")).await?;
    jobs.worktree("sync", &tree).await?;
    jobs.worktree("add", &tree).await?;
    jobs.worktree("seed", &seed("new")).await?;
    let file = store.0.join("jobs/workspace/repos/acme__demo/file");
    fs::write(&file, "local")?;
    let mut queue = VecDeque::new();
    for id in [
        "ordinary", "base", "again", "linked", "invalid", "unseeded", "personal", "page",
        "relation",
    ] {
        let mut row = json!({"id":id,"bot":"demo","generation":1,"lane":"main",
            "config":{"runtime":"codex","synthetic_case":"checkout","model":"synthetic"},
            "conversation":{"id":"room"},"message":{"id":id,"body":"hello","from_actor":"human:test"}});
        if id != "ordinary" {
            row["config"]["repo"] = json!("acme/demo");
        }
        if matches!(id, "linked" | "invalid") {
            row["worktree"] = tree.clone();
        }
        if id == "invalid" {
            row["worktree"]["path"] = json!("../outside");
            row["config"]["fallback"] = json!({"runtime":"claude","model":"fixture"});
        }
        if id == "base" {
            row["start_reservation_seconds"] = json!(30);
        }
        if id == "personal" {
            row["personal"] = json!(true);
            row["worktree"] = json!({"repo":"acme/demo","path":"../invalid"});
        }
        if id == "page" {
            row["make_page"] = json!({"task":{"id":"page-task"}});
        }
        if id == "relation" {
            row["lane"] = json!("entity:sample");
        }
        if matches!(id, "unseeded" | "page" | "relation") {
            row["config"]["repo"] = json!("acme/unseeded");
        }
        queue.push_back(row);
    }
    let key = format!("{:x}", Sha256::digest(b"repository:acme/demo"));
    let maintenance = fs::OpenOptions::new()
        .write(true)
        .open(store.0.join(format!("jobs/locks/{key}.lock")))?;
    maintenance.try_lock()?;
    let shared = Arc::new(Mutex::new(Hub {
        queue,
        maintenance: Some(maintenance),
        ..Default::default()
    }));
    run(listener, &config, &shared).await?;
    let hub = shared.lock().unwrap();
    assert_eq!(hub.complete.len(), 9);
    assert_eq!(
        hub.places,
        [
            json!({}),
            json!({"waiting":"pre-start requirements"}),
            json!({})
        ]
    );
    assert!(hub.maintenance.is_none());
    for (id, label) in [
        ("ordinary", "absent"),
        ("base", "base"),
        ("again", "base"),
        ("linked", "task"),
        ("personal", "copy"),
        ("page", "page"),
        ("relation", "scratch"),
    ] {
        assert_eq!(hub.complete[id]["outcome"], "completed");
        assert_eq!(hub.complete[id]["text"], label);
    }
    assert_eq!(hub.complete["base"]["session"]["kind"], "new");
    assert_eq!(hub.complete["again"]["session"]["kind"], "resumed");
    assert_eq!(hub.complete["again"]["timings"]["warm"], true);
    assert_eq!(hub.complete["linked"]["session"]["kind"], "new");
    for id in ["base", "again"] {
        assert!(
            hub.events[id]
                .iter()
                .any(|e| e.to_string().contains("uncommitted changes"))
        );
    }
    for id in ["invalid", "unseeded"] {
        assert_eq!(hub.complete[id]["outcome"], "interrupted");
        assert!(
            hub.complete[id]["text"]
                .as_str()
                .unwrap()
                .contains("Checkout preparation failed")
        );
        assert!(!hub.starts.contains_key(id));
        assert_eq!(hub.complete[id]["last_seq"], 0);
    }
    for id in ["personal", "page", "relation"] {
        assert_eq!(hub.complete[id]["timings"]["warm"], false);
    }
    assert!(fs::read_dir(store.0.join("turn-spaces"))?.next().is_none());
    assert_eq!(fs::read_to_string(file)?, "local");
    Ok(())
}

async fn run(
    listener: tokio::net::TcpListener,
    config: &std::path::Path,
    shared: &Arc<Mutex<Hub>>,
) -> Result<()> {
    let app = Router::new()
        .route("/api/v2/{*path}", post(reply))
        .route(
            "/api/v2/runners/desired",
            get(|| async { Json(json!({"features":{"run_session":true,"run_timings":true}})) }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let output = timeout(
        Duration::from_secs(30),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(config.parent().unwrap())
            .kill_on_drop(true)
            .arg("--config")
            .arg(config)
            .args(["run", "--once"])
            .output(),
    )
    .await??;
    server.abort();
    ensure!(
        output.status.success(),
        "runner failed with {:?}",
        output.status.code()
    );
    Ok(())
}

fn git(dir: &std::path::Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()?;
    ensure!(output.status.success(), "fixture git {} failed", args[0]);
    Ok(String::from_utf8(output.stdout)?)
}

#[tokio::test]
async fn managed_base_publication_distinguishes_branches_at_the_same_commit() -> Result<()> {
    for branch in ["main", "local", "detached", "unborn"] {
        let root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let config = root.path().join("runner.json");
        fs::write(
            &config,
            json!({"synthetic":true,"url":url,"capacity":1}).to_string(),
        )?;
        let store = Config::open(&config)?.store()?;
        let jobs = Jobs::new(&store.0)?;
        let seed = json!({"repo":"acme/demo","files":{"file":"original"}});
        jobs.worktree("seed", &seed).await?;
        jobs.worktree("sync", &seed).await?;
        let source = store.0.join("jobs/sources/acme__demo");
        let peer = store.0.join("jobs/mirrors/acme__demo");
        assert_eq!(
            git(&peer, &["rev-parse", "--is-bare-repository"])?.trim(),
            "true"
        );
        let base = store.0.join("jobs/workspace/repos/acme__demo");
        let main = git(&base, &["rev-parse", "HEAD"])?;
        match branch {
            "local" => {
                git(&base, &["switch", "--no-track", "-c", "local"])?;
            }
            "detached" => {
                git(&base, &["switch", "--detach", "main"])?;
            }
            "unborn" => {
                git(&base, &["symbolic-ref", "HEAD", "refs/heads/unborn"])?;
            }
            _ => {}
        }
        if branch != "unborn" {
            assert_eq!(git(&base, &["rev-parse", "HEAD"])?, main);
        }
        fs::write(base.join("draft"), "keep me")?;
        let heads = |dir| git(dir, &["for-each-ref", "refs/heads"]);
        let before = (
            heads(&base)?,
            heads(&source)?,
            heads(&peer)?,
            fs::read(base.join(".git/HEAD"))?,
        );
        let shared = Arc::new(Mutex::new(Hub {
            queue: VecDeque::from([
                json!({"id":"sample","bot":"demo","generation":1,"lane":"main",
                "config":{"runtime":"codex","synthetic_case":"checkout","model":"synthetic",
                    "repo":"acme/demo"},
                "conversation":{"id":"room"},
                "message":{"id":"sample","body":"hello","from_actor":"human:test"}}),
            ]),
            ..Default::default()
        }));
        run(listener, &config, &shared).await?;
        assert_eq!(
            (
                heads(&base)?,
                heads(&source)?,
                heads(&peer)?,
                fs::read(base.join(".git/HEAD"))?
            ),
            before
        );
        assert_eq!(fs::read(base.join("draft"))?, b"keep me");
        let hub = shared.lock().unwrap();
        let done = &hub.complete["sample"];
        if branch == "unborn" {
            assert!(!hub.starts.contains_key("sample"));
            assert_eq!(done["outcome"], "interrupted");
            assert!(done["text"].as_str().unwrap().contains("no commit"));
            continue;
        }
        assert_eq!(done["outcome"], "completed", "{branch}");
        assert_eq!(done["text"], "base");
        for (needle, expected) in [("no upstream", "local"), ("detached", "detached")] {
            let found = hub.events["sample"].iter().any(|row| {
                row["kind"] == "diagnostic"
                    && row["payload"]["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(needle))
            });
            assert_eq!(found, branch == expected, "{branch} {needle}");
        }
    }
    Ok(())
}
