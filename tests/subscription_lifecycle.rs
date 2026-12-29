use anyhow::Result;
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use chrono::{TimeDelta, Utc};
use runner_rust::{
    accounts::Accounts,
    hub::Hub,
    state::{self, Config},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

fn config() -> Value {
    json!({"synthetic":true, "url":"http://127.0.0.1:12780",
    "profiles":{"private":{"share_operator":false,"runtimes":{"codex":true,"claude":true}}},
    "integrations":{"accounts":{"subscriptions":[
        {"id":"a","runtime":"codex","revision":5,"capacity":1,"active":true},
        {"id":"b","runtime":"claude","revision":3,"active":true}
    ]}}})
}

fn accounts() -> Result<Accounts> {
    Accounts::new(&serde_json::from_value(config())?)
}

type Calls = Arc<Mutex<Vec<Value>>>;

async fn hub(replies: Vec<(u16, Value)>) -> Result<(Hub, Calls)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let calls = Calls::default();
    let log = calls.clone();
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let app = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, bytes: Bytes| {
            let queue = queue.clone();
            let log = log.clone();
            async move {
                let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                log.lock()
                    .unwrap()
                    .push(json!({"method":method.as_str(),"path":uri.to_string(),
                "key":headers.get("Idempotency-Key").and_then(|v|v.to_str().ok()), "body":body}));
                let (status, reply) = queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or((500, Value::Null));
                (StatusCode::from_u16(status).unwrap(), Json(reply))
            }
        },
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((hub, calls))
}

fn codex() -> Value {
    json!({"runtime":"codex"})
}

fn candidate() -> Value {
    json!({"id":"turn-1","subscriptions":[{"id":"a","runtime":"codex","activate":true}]})
}

fn rotate() -> Value {
    json!({"id":"turn-1","subscriptions":[{"id":"a","runtime":"codex",
        "revision":5,"synthetic_refresh":true}]})
}

#[tokio::test]
async fn activate_only_the_selected_hop_and_release_on_drop() -> Result<()> {
    let accounts = accounts()?;
    let (hub, log) = hub(vec![(
        200,
        json!({"subscription_activated":true,
        "subscriptions":[{"runtime":"claude","id":"b","revision":3},
            {"runtime":"codex","id":"a","revision":5}]}),
    )])
    .await?;
    let primary = accounts
        .activate(&hub, &candidate(), &json!({"harness":"claude-code"}))
        .await?;
    assert!(primary.subscription.is_none());
    assert!(log.lock().unwrap().is_empty());
    let fallback = accounts.activate(&hub, &candidate(), &codex()).await?;
    assert_eq!(fallback.subscription.as_deref(), Some("a"));
    assert!(accounts.choose(&rotate(), &codex()).is_err());
    drop(fallback);
    assert!(accounts.choose(&rotate(), &codex()).is_ok());
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["method"], "GET");
    assert_eq!(
        log[0]["path"],
        "/api/v2/credential-runtime?subscription_runtime=codex"
    );
    Ok(())
}

#[tokio::test]
async fn refuse_rollback_removed_mismatched_stale_or_non_metadata_grants() -> Result<()> {
    let accounts = accounts()?;
    let grant = json!({"runtime":"codex","id":"a","revision":5});
    let replies = vec![
        (200, json!({"subscriptions":[grant]})),
        (
            200,
            json!({"subscription_activated":true,"subscriptions":[]}),
        ),
        (
            200,
            json!({"subscription_activated":true,"subscriptions":[{"runtime":"codex","id":"b","revision":5}]}),
        ),
        (
            200,
            json!({"subscription_activated":true,"subscriptions":[{"runtime":"codex","id":"a","revision":4}]}),
        ),
        (
            200,
            json!({"subscription_activated":true,"subscriptions":[grant, grant]}),
        ),
        (
            200,
            json!({"subscription_activated":true,"subscriptions":[{"runtime":"codex","id":"a","revision":5,"value":false}]}),
        ),
    ];
    let n = replies.len();
    let (hub, log) = hub(replies).await?;
    for _ in 0..n {
        assert!(
            accounts
                .activate(&hub, &candidate(), &codex())
                .await
                .is_err()
        );
    }
    let mut bad = candidate();
    bad["subscriptions"][0]["env"] = json!({});
    assert!(accounts.activate(&hub, &bad, &codex()).await.is_err());
    assert!(
        accounts
            .activate(&hub, &candidate(), &json!({"runtime":"unknown&other=x"}))
            .await
            .is_err()
    );
    assert_eq!(log.lock().unwrap().len(), n);
    assert!(accounts.choose(&rotate(), &codex()).is_ok());
    Ok(())
}

#[tokio::test]
async fn rotation_retries_the_same_proposal_without_holding_capacity() -> Result<()> {
    let accounts = accounts()?;
    let (hub, log) = hub(vec![
        (503, json!({})),
        (200, json!({"stored":true,"revision":6})),
    ])
    .await?;
    let lease = accounts.activate(&hub, &rotate(), &codex()).await?;
    lease.try_record(&json!({"kind":"tokens","usage":{"input":7,"cached":2}}))?;
    lease.finish(&hub, "turn-1").await?;
    let old = accounts.choose(&rotate(), &codex())?;
    accounts.poll_refreshes(&hub, false).await?;
    assert!(!old.current());
    old.try_record(&json!({"kind":"tokens","usage":{"input":10}}))?;
    drop(old);
    let mut next = rotate();
    next["subscriptions"][0]["revision"] = json!(6);
    assert!(accounts.choose(&next, &codex()).is_ok());
    let rows = accounts.subscription_report(0);
    let row = rows.iter().find(|r| r["id"] == "a").unwrap();
    assert_eq!(row["usage"]["input"], 7);
    assert_eq!(row["busy"], 0);
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0], log[1]);
    assert_eq!(
        log[0],
        json!({"method":"POST","path":"/api/v2/runner-model-subscription-refresh",
        "key":"subscription:turn-1:a","body":{"attempt":"turn-1","subscription":"a",
        "revision":5,"synthetic_refresh":true}})
    );
    Ok(())
}

#[tokio::test]
async fn failed_rotation_yields_to_another_plan_and_usage_poll() -> Result<()> {
    let mut fixture = config();
    fixture["integrations"]["accounts"]["subscriptions"][1] =
        json!({"id":"b","runtime":"codex","revision":5,"active":true});
    let accounts = Accounts::new(&serde_json::from_value(fixture)?)?;
    let (hub, log) = hub(vec![
        (503, json!({})),
        (503, json!({})),
        (503, json!({})),
        (200, json!({"refreshes":[]})),
        (200, json!({"stored":true,"revision":6})),
        (409, json!({})),
    ])
    .await?;
    let mut other = rotate();
    other["id"] = json!("turn-2");
    other["subscriptions"][0]["id"] = json!("b");
    for claim in [rotate(), other.clone()] {
        accounts
            .choose(&claim, &codex())?
            .finish(&hub, claim["id"].as_str().unwrap())
            .await?;
    }
    accounts.poll_refreshes(&hub, true).await?;
    accounts.poll_refreshes(&hub, false).await?;
    assert!(accounts.choose(&other, &codex()).is_err());
    other["subscriptions"][0]["revision"] = json!(6);
    assert!(accounts.choose(&other, &codex()).is_ok());
    accounts.poll_refreshes(&hub, false).await?;
    accounts.poll_refreshes(&hub, false).await?;
    assert!(accounts.choose(&rotate(), &codex()).is_ok());
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 6);
    assert_eq!(log[0], log[2]);
    assert_eq!(log[3]["path"], "/api/v2/runner-subscription-refreshes");
    assert_eq!(log[1], log[4]);
    assert_eq!(log[0], log[5]);
    Ok(())
}

#[tokio::test]
async fn late_acknowledgement_cannot_replace_a_newer_proposal() -> Result<()> {
    let accounts = accounts()?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let waiting = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let received = waiting.clone();
    let resume = release.clone();
    let app = Router::new().fallback(move |Json(request): Json<Value>| {
        let received = received.clone();
        let resume = resume.clone();
        async move {
            if request["attempt"] == "turn-1" {
                received.notify_one();
                resume.notified().await;
                Json(json!({"stored":true,"revision":99}))
            } else {
                Json(json!({"stored":request["attempt"] == "turn-2","revision":6}))
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let first = accounts.choose(&rotate(), &codex())?;
    let sender = hub.clone();
    let in_flight = tokio::spawn(async move { first.finish(&sender, "turn-1").await });
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified()).await?;
    let mut claim = rotate();
    claim["id"] = json!("turn-2");
    accounts
        .choose(&claim, &codex())?
        .finish(&hub, "turn-2")
        .await?;
    release.notify_one();
    in_flight.await??;
    assert!(accounts.choose(&claim, &codex()).is_ok());
    accounts.poll_refreshes(&hub, false).await?;
    claim["subscriptions"][0]["revision"] = json!(6);
    assert!(accounts.choose(&claim, &codex()).is_ok());
    Ok(())
}

#[tokio::test]
async fn reopen_keeps_only_acknowledged_rotations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("synthetic.json");
    state::write(&file, &config())?;
    let cfg = Config::open(&file)?;
    let (hub, log) = hub(vec![
        (503, json!({})),
        (200, json!({"stored":true,"revision":6})),
    ])
    .await?;
    let accounts = Accounts::open(&cfg)?;
    let lease = accounts.choose(&rotate(), &codex())?;
    lease.try_record(&json!({"kind":"tokens","usage":{"input":9}}))?;
    lease.finish(&hub, "turn-1").await?;
    // Exercise a snapshot write while the unsent proposal is still in memory.
    let next = accounts.choose(&rotate(), &codex())?;
    next.try_record(&json!({"kind":"tokens","usage":{"input":1}}))?;
    drop(next);
    drop(accounts);

    let reopened = Accounts::open(&cfg)?;
    reopened.poll_refreshes(&hub, false).await?;
    assert_eq!(log.lock().unwrap().len(), 1);
    let mut claim = rotate();
    claim["id"] = json!("turn-2");
    reopened
        .choose(&claim, &codex())?
        .finish(&hub, "turn-2")
        .await?;
    drop(reopened);

    let restored = Accounts::open(&cfg)?;
    restored.poll_refreshes(&hub, false).await?;
    assert!(restored.choose(&claim, &codex()).is_err());
    claim["subscriptions"][0]["revision"] = json!(6);
    assert!(restored.choose(&claim, &codex()).is_ok());
    let rows = restored.subscription_report(0);
    let row = rows.iter().find(|r| r["id"] == "a").unwrap();
    assert_eq!(row["usage"]["input"], 10);
    assert_eq!(row["busy"], 0);
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1]["key"], "subscription:turn-2:a");
    Ok(())
}

#[tokio::test]
async fn changed_identity_and_external_replacement_cancel_retries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("synthetic.json");
    state::write(&file, &config())?;
    let cfg = Config::open(&file)?;
    let sender = Accounts::open(&cfg)?;
    let sibling = Accounts::open(&cfg)?;
    let (hub, log) = hub(vec![(503, json!({})), (503, json!({}))]).await?;
    let first = sender.choose(&rotate(), &codex())?;
    first.try_identity(&json!({"account":{"type":"chatgpt","email":"one@example.test"}}))?;
    first.finish(&hub, "turn-1").await?;
    let mut claim = rotate();
    claim["id"] = json!("turn-2");
    let second = sender.choose(&claim, &codex())?;
    second.try_identity(&json!({"account":{"type":"chatgpt","email":"two@example.test"}}))?;
    sender.poll_refreshes(&hub, false).await?;
    assert_eq!(log.lock().unwrap().len(), 1);
    second.finish(&hub, "turn-2").await?;
    sibling.refresh("codex", "a", 7, false)?;
    sender.poll_refreshes(&hub, false).await?;
    assert_eq!(log.lock().unwrap().len(), 2);
    claim["subscriptions"][0]["revision"] = json!(7);
    assert!(sender.choose(&claim, &codex()).is_err());
    Ok(())
}

#[tokio::test]
async fn refusal_or_replacement_discards_a_pending_rotation() -> Result<()> {
    let accounts = accounts()?;
    let (hub, log) = hub(vec![
        (200, json!({"stored":false,"revision":99})),
        (500, json!({})),
    ])
    .await?;
    accounts
        .activate(&hub, &rotate(), &codex())
        .await?
        .finish(&hub, "turn-1")
        .await?;
    accounts.poll_refreshes(&hub, false).await?;
    assert_eq!(log.lock().unwrap().len(), 1);
    let mut second = rotate();
    second["id"] = json!("turn-2");
    accounts
        .activate(&hub, &second, &codex())
        .await?
        .finish(&hub, "turn-2")
        .await?;
    accounts.refresh("codex", "a", 7, false)?;
    accounts.poll_refreshes(&hub, false).await?;
    assert_eq!(log.lock().unwrap().len(), 2);
    assert!(accounts.choose(&rotate(), &codex()).is_err());
    Ok(())
}

#[test]
fn subscription_windows_survive_reopen_without_charging_the_operator() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("synthetic.json");
    state::write(&file, &config())?;
    let cfg = Config::open(&file)?;
    let accounts = Accounts::open(&cfg)?;
    let mut attempt = rotate();
    attempt["profile"] = json!("private");
    let lease = accounts.choose_at(&attempt, &codex(), 100)?;
    lease.try_record_at(
        &json!({"kind":"rate_limits","window_minutes":300,
        "used_percent":100,"resets_at":"1970-01-01T01:00:00Z","attempt_id":"wrong",
        "subscription_id":"wrong","origin":"login"}),
        100,
    )?;
    lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), 100)?;
    drop(lease);
    let reopened = Accounts::open(&cfg)?;
    let row = &reopened.readiness_at(101)["codex"];
    assert!(row["five_hour"].is_null());
    let window = &row["profiles"]["private"]["five_hour"];
    assert_eq!(window["origin"], "subscription");
    assert_eq!(window["subscription_id"], "a");
    assert_eq!(window["attempt_id"], "turn-1");
    assert_eq!(window["reported_at"], "1970-01-01T00:01:40Z");
    assert!(reopened.choose_at(&attempt, &codex(), 101).is_err());
    assert!(
        reopened
            .choose_at(&json!({"profile":"private"}), &codex(), 101)
            .is_ok()
    );
    assert!(reopened.readiness_at(3600)["codex"]["profiles"]["private"]["five_hour"].is_null());
    reopened.refresh("codex", "a", 6, true)?;
    assert!(reopened.readiness_at(101)["codex"]["profiles"]["private"]["five_hour"].is_null());
    Ok(())
}

#[tokio::test]
async fn weekly_reports_retry_exactly_and_never_read_the_default_login() -> Result<()> {
    let accounts = accounts()?;
    let private = json!({"profile":"private"});
    let claude = json!({"runtime":"claude"});
    let plan = json!({"subscriptions":[{"id":"b","runtime":"claude","revision":3}]});
    let reset = (Utc::now() + TimeDelta::hours(1)).to_rfc3339();
    let mut event = json!({"kind":"rate_limits","window_minutes":10080,"used_percent":100,
        "resets_at":reset, "ignored":"discard"});
    accounts.choose(&private, &codex())?.try_record(&event)?;
    accounts.choose(&json!({}), &codex())?.try_record(&event)?;
    event["used_percent"] = json!(21);
    accounts.choose(&plan, &claude)?.try_record(&event)?;
    let (hub, log) = hub(vec![
        (200,json!({"refreshes":[{"id":"one","runtime":"codex","profile":"private"}]})),
        (503,json!({})),
        (200,json!({})),
        (200,json!({"refreshes":[{"id":"two","runtime":"claude","profile":null,"subscription":"b"}]})),
        (409,json!({})),
        (200,json!({"refreshes":[{"id":"three","runtime":"codex","profile":""}]})),
        (200,json!({})),
        (200,json!({"refreshes":[{"id":"four","runtime":"codex","profile":"private"}]})),
        (200,json!({})),
    ]).await?;
    assert!(accounts.poll_refreshes(&hub, true).await.is_err());
    event["resets_at"] = json!((Utc::now() + TimeDelta::days(10)).to_rfc3339());
    accounts.choose(&private, &codex())?.try_record(&event)?;
    accounts.poll_refreshes(&hub, false).await?;
    for _ in 0..3 {
        accounts.poll_refreshes(&hub, true).await?;
    }
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 9);
    assert_eq!(log[0]["path"], "/api/v2/runner-subscription-refreshes");
    assert_eq!(
        log[1]["path"],
        "/api/v2/runner-subscription-refreshes/one/report"
    );
    assert_eq!(log[1], log[2]);
    assert_eq!(log[1]["body"]["weekly"]["status"], "rejected");
    assert_eq!(log[1]["body"]["weekly"]["used_percent"], 100);
    assert_eq!(
        log[4]["body"],
        json!({"state":"succeeded","runtime":"claude","profile":null,
        "subscription":"b","plan":{"used_percent":21,"resets_at":reset}})
    );
    assert_eq!(log[6]["body"]["state"], "unavailable");
    assert_eq!(log[8]["body"]["state"], "failed");
    assert!(!json!(&*log).to_string().contains("discard"));
    Ok(())
}
