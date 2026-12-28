use anyhow::Result;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::{
    harnesses::Harnesses,
    hub::Hub,
    state::{Config, write},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

fn declaration(id: &str, host: &str) -> String {
    format!(
        r#"
id = "{id}"
name = "Fixture"
host = "{host}"
executable = "{id}"
providers = ["lab"]
[version]
minimum = "1.0.0"
broken = [">=3.0.0 <3.1.0"]
[install]
method = "npm"
package = "fixture"
"#
    )
}

fn lab(fixture: Value) -> Result<(TempDir, Config)> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("config.json");
    write(
        &file,
        &json!({"synthetic":true, "url":"http://127.0.0.1:8123",
            "integrations":{"harnesses":{
                "manifests":{"claude-code.toml":declaration("claude-code", "claude")},
                "fixtures":{"claude-code":fixture}
            }}
        }),
    )?;
    Ok((temp, Config::open(&file)?))
}

fn open(config: &Config) -> Result<Harnesses> {
    Ok(Harnesses::open(config)?.expect("enabled fixture"))
}

fn row(manager: &Harnesses, now: u64) -> Value {
    manager.report(
        &json!({"claude":{"authenticated":"rejected", "commands":true}}),
        now,
    )["claude-code"]
        .clone()
}

fn action(id: &str, command: &str) -> Value {
    json!({"actions":[{"id":id,"action":command,"harness":"claude-code"}]})
}

#[test]
fn assignments_protect_required_tools_and_removal_waits_for_inventory_and_idle() -> Result<()> {
    let (_dir, mut config) = lab(json!({"managed":"1.2.0","external":"1.0.0"}))?;
    let settings = &mut config.integrations["harnesses"];
    settings["owned"] = json!(true);
    settings["manifests"]["pi.toml"] = json!(declaration("pi", "pi"));
    settings["manifests"]["codex.toml"] = json!(declaration("codex", "codex"));
    settings["manifests"]["antigravity.toml"] = json!(declaration("antigravity", "antigravity"));
    settings["gateway_runtime"] = json!("pi");
    let mut h = open(&config)?;
    let idle = HashSet::new();
    h.advance(
        &json!({"choices":{"claude-code":false,"codex":false}}),
        &idle,
        0,
    )?;
    assert_eq!(row(&h, 0)["source"], "tools");
    h.assignments(&json!({"assignments":[{"config":{
        "runtime":"antigravity",
        "task_model":{"model":"a","runtime":"claude"},
        "fallback":{"model":"b","harness":"codex"}
    }}]}));
    h.advance(&Value::Null, &idle, 1)?;
    let rows = h.report(&Value::Null, 1);
    for id in ["claude-code", "pi", "codex", "antigravity"] {
        assert_eq!(rows[id]["wanted"], true, "{id}");
    }
    assert_eq!(row(&open(&config)?, 1)["wanted"], true);
    h.assignments(&json!([]));
    h.advance(&Value::Null, &HashSet::from(["*".into()]), 2)?;
    assert_eq!(row(&h, 2)["source"], "tools");
    h.advance(&Value::Null, &idle, 3)?;
    assert_eq!(row(&h, 3)["source"], "path");
    assert_eq!(row(&h, 3)["version"], "1.0.0");
    Ok(())
}

#[test]
fn owned_fallback_and_npm_recovery_do_not_replace_a_personal_copy() -> Result<()> {
    let (_dir, mut config) = lab(json!({"latest":"3.0.0","external":"1.0.0",
        "versions":["2.0.0","2.2.1","2.3.0-rc","3.1.0"]}))?;
    config.integrations["harnesses"]["needed"] = json!(["claude"]);
    let mut personal = open(&config)?;
    let idle = HashSet::new();
    personal.advance(&Value::Null, &idle, 0)?;
    assert_eq!(row(&personal, 0)["state"], "idle");
    config.integrations["harnesses"]["owned"] = json!(true);
    let mut h = open(&config)?;
    h.advance(&Value::Null, &idle, 1)?;
    assert_eq!(row(&h, 1)["state"], "installing");
    h.advance(&Value::Null, &HashSet::from(["claude".into()]), 2)?;
    assert_eq!(row(&h, 2)["source"], "path");
    let mut resumed = open(&config)?;
    resumed.advance(&Value::Null, &idle, 3)?;
    assert_eq!(row(&resumed, 3)["version"], "2.2.1");
    assert_eq!(row(&resumed, 3)["source"], "tools");
    assert_eq!(row(&resumed, 3)["authenticated"], "failed");
    assert_eq!(row(&resumed, 3)["commands"], true);
    resumed.wake();
    resumed.advance(&Value::Null, &idle, 4)?;
    let status = row(&resumed, 4);
    assert_eq!(status["latest"], "3.0.0");
    assert_eq!(status["update_available"], false);
    assert!(status["detail"].as_str().unwrap().contains("known-broken"));
    Ok(())
}

#[test]
fn malformed_probe_keeps_external_fallback_and_install_retries_are_bounded() -> Result<()> {
    let (_dir, mut config) =
        lab(json!({"external":"1.0.0","latest":"2.0.0","probe_output":"wrong version"}))?;
    config.integrations["harnesses"]["owned"] = json!(true);
    config.integrations["harnesses"]["defaults"] = json!(["claude"]);
    let mut h = open(&config)?;
    let idle = HashSet::new();
    let mut now = 0;
    for delay in [60, 120, 240, 480, 960, 1800, 1800] {
        h.advance(&Value::Null, &idle, now)?;
        now += delay;
        h.advance(&Value::Null, &idle, now - 1)?;
        assert_eq!(row(&h, now - 1)["state"], "failed");
        assert_eq!(row(&h, now - 1)["source"], "path");
        assert_eq!(row(&h, now)["state"], "idle");
    }
    config.integrations["harnesses"]["fixtures"]["claude-code"]["probe_output"] =
        json!("lab 2.0.0");
    let mut h = open(&config)?;
    h.advance(&Value::Null, &idle, now)?;
    h.advance(&Value::Null, &idle, now + 1)?;
    assert_eq!(row(&h, now + 1)["version"], "2.0.0");
    Ok(())
}

#[test]
fn daily_switch_waits_until_cold_or_two_days_but_never_switches_while_busy() -> Result<()> {
    let idle = HashSet::new();
    let busy = HashSet::from(["claude".into()]);
    for warm in [false, true] {
        let (_dir, config) = lab(json!({"managed":"1.0.0","latest":"2.0.0"}))?;
        let mut h = open(&config)?;
        h.advance(&Value::Null, &busy, 0)?;
        h.advance(&Value::Null, &busy, 1)?;
        let mut h = open(&config)?;
        h.advance(&Value::Null, &idle, 3600)?;
        assert_eq!(row(&h, 3600)["state"], "updating");
        let switch = if warm {
            h.advance(&Value::Null, &busy, 172801)?;
            assert_eq!(row(&h, 172801)["version"], "1.0.0");
            172802
        } else {
            3601
        };
        h.advance(&Value::Null, &idle, switch)?;
        assert_eq!(row(&h, switch)["version"], "2.0.0");
    }
    Ok(())
}

#[test]
fn pin_cancels_daily_update_and_an_owner_update_moves_the_pin() -> Result<()> {
    let (_dir, config) = lab(json!({"managed":"1.0.0","latest":"2.0.0"}))?;
    let mut h = open(&config)?;
    let busy = HashSet::from(["claude".into()]);
    let idle = HashSet::new();
    h.advance(&Value::Null, &busy, 0)?;
    h.advance(&Value::Null, &busy, 1)?;
    h.advance(&action("one", "pin"), &idle, 2)?;
    assert_eq!(row(&h, 2)["state"], "idle");
    assert_eq!(row(&h, 2)["pin"], "1.0.0");
    h.advance(&action("two", "update"), &busy, 3)?;
    h.advance(&action("two", "update"), &idle, 4)?;
    let mut h = open(&config)?;
    assert_eq!(row(&h, 4)["pin"], "2.0.0");
    h.advance(&action("three", "unpin"), &idle, 5)?;
    assert_eq!(row(&h, 5)["pinned"], false);
    Ok(())
}

type Reports = Arc<Mutex<Vec<(String, Value)>>>;

#[test]
fn refused_actions_and_a_failed_update_leave_the_existing_version_intact() -> Result<()> {
    let (_dir, mut config) = lab(json!({"managed":"1.1.0","latest":"3.0.0"}))?;
    let settings = &mut config.integrations["harnesses"];
    settings["manifests"]["pi.toml"] = json!(declaration("pi", "pi"));
    settings["fixtures"]["pi"] = json!({"external":"1.2.3"});
    let mut h = open(&config)?;
    let requests = json!({"actions":[
        {"id":"missing","action":"pin","harness":"unknown"},
        {"id":"personal","action":"update","harness":"pi"},
        {"id":"bad","action":"delete","harness":"claude-code"},
        {"id":"manual","action":"update","harness":"claude-code"}
    ]});
    h.advance(&requests, &HashSet::new(), 0)?;
    let snapshot: Value = runner_rust::state::read(&config.root().join("harness-state.json"))?;
    let states = snapshot["pending"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["id"].as_str().unwrap(),
                item["state"].as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        states,
        [
            ("missing", "failed"),
            ("personal", "failed"),
            ("bad", "failed"),
            ("manual", "running"),
            ("manual", "failed")
        ]
    );
    assert_eq!(row(&h, 1799)["state"], "failed");
    assert_eq!(row(&h, 1800)["state"], "idle");
    assert_eq!(row(&h, 1800)["version"], "1.1.0");
    Ok(())
}

async fn receive(
    State(reports): State<Reports>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut reports = reports.lock().unwrap();
    reports.push((
        headers["idempotency-key"].to_str().unwrap().to_owned(),
        body,
    ));
    let status = if reports.len() == 2 {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (status, Json(json!({})))
}

#[tokio::test]
async fn terminal_receipt_replays_after_restart_and_repeated_action_is_inert() -> Result<()> {
    let reports = Reports::default();
    let app = Router::new()
        .route(
            "/api/v2/runner-harness-actions",
            get(|| async {
                Json(json!({"actions":[
                    {"id":"../bad","harness":"claude-code","action":"pin"},
                    {"id":"go","harness":"claude-code","action":"update"}
                ]}))
            }),
        )
        .route("/api/v2/runner-harness-actions/go/report", post(receive))
        .with_state(reports.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_dir, config) = lab(json!({"managed":"1.0.0","latest":"2.0.0"}))?;
    for t in 0..4 {
        let mut h = open(&config)?;
        h.tick(&hub, &HashSet::new(), t).await?;
    }
    server.abort();
    assert_eq!(row(&open(&config)?, 4)["state"], "idle");
    let observed = reports.lock().unwrap();
    assert_eq!(observed.len(), 3);
    assert_eq!(observed[0].1["state"], "running");
    assert_eq!(
        observed[1].1,
        json!({"state":"done","message":"Fixture is at 2.0.0"})
    );
    assert_ne!(observed[0].0, observed[1].0);
    assert_eq!(observed[1], observed[2]);
    Ok(())
}
