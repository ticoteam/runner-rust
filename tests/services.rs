use anyhow::Result;
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use runner_rust::{hub::Hub, services::*};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

async fn server(app: Router) -> Result<(Hub, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((hub, task))
}

#[test]
fn watcher_contract_and_limits() -> Result<()> {
    let specs = watchers(&json!([
        {"name":"brief", "every":"5m", "run":"scripts/scan 'one two' \"\"","timeout":1},
        {"name":"off","every":"2h","run":"bin/task","enabled":false}
    ]))?;
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].argv, ["scripts/scan", "one two", ""]);
    assert_eq!(specs[0].every, 300);
    for wrong in [
        json!({"run":"../escape","name":"test","every":"1m"}),
        json!({"run":"tool","name":"test","every":"59s"}),
        json!({"run":"tool","name":"test","every":"1m","timeout":"6m"}),
        json!({"run":"tool","name":"test","every":"1m","unsupported":true}),
        json!({"run":"tool '","name":"test","every":"1m"}),
    ] {
        assert!(watchers(&json!([wrong])).is_err());
    }
    let report = concat!(
        "tico-event {\"op\":\"task\",\"key\":\"abc\",\"incident\":false,\"extra\":true}\n",
        "tico-event {\"op\":\"comment\",\"key\":\"d\",\"incident\":true}\n",
        "tico-event {\"op\":\"ignored\"}\nend"
    );
    let (rows, log) = events(report);
    assert_eq!(rows[0], json!({"op":"task","key":"abc"}));
    assert_eq!(rows[1]["incident"], true);
    assert_eq!(log, "tico-event {\"op\":\"ignored\"}\nend");
    assert_eq!(events(&report.repeat(60)).0.len(), 50);
    Ok(())
}

#[tokio::test]
async fn reports_commit_only_the_accepted_cursor() -> Result<()> {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let saved = calls.clone();
    let app = Router::new().route(
        "/api/v2/runners/watchers",
        post(move |Json(body): Json<Value>| {
            let saved = saved.clone();
            async move {
                let mut values = saved.lock().unwrap();
                values.push(body);
                let status = if values.len() == 1 {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::OK
                };
                (status, Json(json!({})))
            }
        }),
    );
    let (hub, server) = server(app).await?;
    let root = tempfile::tempdir()?;
    let row = json!([{"bot":"demo","config":{"runtime":"pi","watchers":[
        {"name":"scan","run":"fixture","every":60}]},
        "watcher_results":{"scan":{"output":"synthetic-value","redact":["synthetic-value"],
        "state":{"counter":1},"expected":null}}}]);
    let mut services = Services::new(root.path(), hub.clone())?;
    assert_eq!(
        services.tick(&row).await?["errors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(services.tick(&row).await?["watchers"], json!([]));
    let mut retry = Services::new(root.path(), hub.clone())?;
    assert_eq!(
        retry.tick(&row).await?["watchers"][0]["output"],
        "[redacted]"
    );
    let mut restart = Services::new(root.path(), hub)?;
    assert_eq!(restart.tick(&row).await?["watchers"], json!([]));
    assert_eq!(calls.lock().unwrap().len(), 2);
    server.abort();
    Ok(())
}

#[test]
fn readiness_per_bot_instructions_and_drift() -> Result<()> {
    let doc = readiness(&json!([
        {"bot":"ready","config":{"runtime":"codex","model":"a"},"manifest":"runtime: codex\nmodel: a\n",
        "commands":[{"name":"compact"}],"skill_commands":[{"name":"compact"},{"name":"brief"}]},
        {"bot":"drift","config":{"runtime":"pi"},"manifest":{"runtime":"claude"}},
        {"bot":"blocked","config":{"runtime":"codex"},"sign_in":"rejected"},
        {"bot":"covered","config":{"runtime":"codex"},"sign_in":"missing","subscribed":true},
        {"bot":"missing","config":{"runtime":"pi"},"repository_present":false}
    ]));
    assert_eq!(doc["bots"]["ready"]["ready"], true);
    assert_eq!(
        doc["bots"]["ready"]["commands"].as_array().unwrap().len(),
        2
    );
    assert_eq!(doc["bots"]["blocked"]["sign_in"], "failed");
    assert_eq!(doc["bots"]["covered"]["ready"], true);
    assert_eq!(doc["bots"]["drift"]["configuration_valid"], false);
    assert_eq!(doc["bots"]["missing"]["ready"], false);
    let with = instructions("Manual part", false)?;
    let replaced = instructions(&with, true)?;
    assert_eq!(instructions(&replaced, true)?, replaced);
    assert!(replaced.starts_with("Manual part") && replaced.contains("Keep no memory"));
    assert!(instructions("<!-- tico:standing -->", false).is_err());
    Ok(())
}

#[test]
fn prompts_filter_and_replay_goals_once_per_revision() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut attempt = json!({"id":"a","bot":"example","thread_id":"thread","after":"previous-page",
        "chat_goal":{"id":"goal","updated_at":"one","status":"active","objective":"Draft proposal"},
        "task":{"title":"Plan","goal":{"goal_id":"goal","objective":"Draft proposal"},"checkpoint":"step 1"},
        "history":[{"id":"1","body":"filtered","audience_limited":true},
                   {"id":"2","body":"written here","same_session":true,"from_actor":"bot:example"},
                   {"id":"3","body":"other session","same_session":false,"from_actor":"bot:example"}],
        "message":{"id":"4","from_actor":"human:owner","body":"continue",
            "refs":{"from_page":{"page":"goals","label":"Targets","body":"never display"}}},
        "pipeline_notes":{"stage":"stage-only"},"run_header":"end"});
    let mut session = PromptState::default();
    let first = session.render(&attempt);
    assert!(
        first.contains("stage-only")
            && first.contains("other session")
            && first.contains("goals card")
    );
    assert!(
        !first.contains("filtered")
            && !first.contains("written here")
            && !first.contains("never display")
    );
    assert!(first.ends_with("end"));
    let retry = session.render(&attempt);
    assert!(retry.contains("step 1") && !retry.contains("stage-only"));
    assert!(session.restore.contains("stage-only"));
    assert!(
        task_goal(temp.path(), "t", &attempt)?
            .unwrap()
            .contains("Draft proposal")
    );
    assert!(task_goal(temp.path(), "t", &attempt)?.is_none());
    attempt["chat_goal"]["updated_at"] = json!("two");
    assert!(task_goal(temp.path(), "t", &attempt)?.is_some());
    assert_eq!(
        waiting_on(&["Waiting on: <what>", "Waiting on: **review**"]).as_deref(),
        Some("Waiting on: review")
    );
    assert_eq!(
        goal_event(&json!({"status":"blocked"})).unwrap()["status"],
        "paused"
    );
    assert_eq!(
        goal_event(&json!({"attachment":{"type":"goal_status","met":true,"sentinel":true}}))
            .unwrap()["status"],
        "cleared"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn searches_require_pressure_ownership_and_same_generation() {
    let root = Path::new("/fixtures/workspace");
    assert!(broad_search(root, &["rg", "--files", "/fixtures"]));
    assert!(!broad_search(
        root,
        &["find", "/fixtures", "-maxdepth", "2"]
    ));
    assert!(!broad_search(
        root,
        &["grep", "-r", "term", "/fixtures/workspace/single"]
    ));
    let mut worker = Searches::default();
    let mut data = json!({"io_psi":20,"searches":[
        {"pid":5,"started":1,"owned":true,"args":["find","/fixtures"]},
        {"pid":6,"started":3,"owned":false,"args":["find","/fixtures"]}]});
    assert!(worker.observe(&data).is_empty());
    tokio::time::advance(Duration::from_secs(20)).await;
    data["searches"][0]["started"] = json!(2);
    assert!(worker.observe(&data).is_empty());
    tokio::time::advance(Duration::from_secs(20)).await;
    assert_eq!(worker.observe(&data), vec![5]);
    data["io_psi"] = json!(0);
    tokio::time::advance(Duration::from_secs(20)).await;
    assert!(worker.observe(&data).is_empty());
}

#[tokio::test]
async fn skill_cache_verification_receipt_and_staging() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let files = json!([{"path":"notes/a","content":"sample"},{"path":"SKILL.md","content":"test"}]);
    let sha = bundle_sha(&files)?;
    assert_eq!(bundle_sha(&json!([files[1], files[0]]))?, sha);
    assert!(bundle_sha(&json!([files[1],{"path":"../x","content":"no"}])).is_err());
    assert!(bundle_sha(&json!([files[1], files[1]])).is_err());
    let listing =
        json!({"skills":[{"name":"brief","sha256":sha},{"name":"broken","sha256":"0".repeat(64)}]});
    let hits = Arc::new(AtomicUsize::default());
    let counter = hits.clone();
    let receipts = Arc::new(Mutex::new(Vec::new()));
    let received = receipts.clone();
    let app = Router::new()
        .route(
            "/api/v2/attempts/a/skills",
            get(move || std::future::ready(Json(listing.clone()))),
        )
        .route(
            "/api/v2/skills/bundles/{sha}",
            get(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                std::future::ready(Json(json!({"files":files})))
            }),
        )
        .route(
            "/api/v2/attempts/a/skills/receipt",
            post(move |Json(body): Json<Value>| {
                received.lock().unwrap().push(body);
                std::future::ready(Json(json!({})))
            }),
        );
    let (hub, server) = server(app).await?;
    let attempt = json!({"id":"a","bot":"example"});
    for _ in 0..2 {
        let stage = prepare_skills(temp.path(), &hub, &attempt).await?.unwrap();
        assert_eq!(
            std::fs::read_to_string(stage.join(".claude/skills/brief/SKILL.md"))?,
            "test"
        );
        assert!(!stage.join(".claude/skills/broken").exists());
    }
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let expected = json!({"staged":[{"name":"brief","sha256":sha}]});
    assert_eq!(*receipts.lock().unwrap(), [expected.clone(), expected]);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn rewrite_refuses_invalid_results_and_stops_at_budget() -> Result<()> {
    let mut job = json!({"id":"fixture", "subscription":{"runtime":"codex","synthetic":true},
        "model":"gpt-example","system":"short","source":"{}",
        "synthetic_reply":{"type":"result","subtype":"success","result":"brief"}});
    assert_eq!(rewrite_result(&job).as_deref(), Some("brief"));
    job["synthetic_reply"]["tools"] = json!(["run"]);
    assert_eq!(rewrite_result(&job), None);
    job["synthetic_reply"]
        .as_object_mut()
        .unwrap()
        .remove("tools");
    job["subscription"]["synthetic"] = json!(false);
    assert_eq!(rewrite_result(&job), None);
    let app = Router::new()
        .route(
            "/api/v2/runner-inbox-rewrites/claim",
            post(move || std::future::ready(Json(json!({"job":job})))),
        )
        .route(
            "/api/v2/runner-inbox-rewrites/complete",
            post(|Json(body): Json<Value>| async move {
                assert!(body["result"].is_null());
                Json(json!({}))
            }),
        );
    let (hub, server) = server(app).await?;
    assert_eq!(drain_rewrites(&hub).await?, 24);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn publish_only_acknowledged_deltas_and_keep_mail_snapshot() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut services = Services::new(root.path(), Hub::new("http://127.0.0.1:9000")?)?;
    let rows = json!([
        {"bot":"one","instructions":"A","mail_agent":true,"checkout_id":"shared","backlog":true,"push_ok":true},
        {"bot":"two","instructions":"B","mail_agent":true,"checkout_id":"shared","backlog":true,"push_ok":true},
        {"bot":"guest","burst_guest":true,"backlog":true,"push_ok":true}
    ]);
    let first = services.tick(&rows).await?;
    assert_eq!(first["backlog"], json!(["one"]));
    let accepted = json!({"one":first["agent_instructions"]["one"]});
    services.acknowledge_instructions(&accepted)?;
    let retry = services.tick(&rows).await?;
    assert!(retry["agent_instructions"]["one"].is_null());
    assert_eq!(
        retry["agent_instructions"]["two"],
        first["agent_instructions"]["two"]
    );
    assert_eq!(
        first["mail_agent_instructions"],
        retry["mail_agent_instructions"]
    );
    assert_eq!(retry["backlog"], json!([]));
    Ok(())
}
