use runner_rust::{
    accounts::Accounts,
    providers::{Adapter, Effect},
    state::Config,
};
use serde_json::{Value, json};

fn adapter() -> Adapter {
    let mut host = Adapter::new("codex", json!({})).unwrap();
    host.begin("synthetic");
    host
}

fn update(host: &mut Adapter, limits: Value) -> Vec<Value> {
    let frame = json!({"method":"account/rateLimits/updated","params":{"rateLimits":limits}});
    host.receive(frame)
        .into_iter()
        .map(|effect| match effect {
            Effect::Event(row) if row["kind"] == "rate_limits" => row,
            _ => panic!("unexpected effect"),
        })
        .collect()
}

fn registry() -> anyhow::Result<Accounts> {
    let config: Config = serde_json::from_value(json!({
        "synthetic":true,"url":"http://127.0.0.1:11111"
    }))?;
    Accounts::new(&config)
}

#[test]
fn monthly_reading_sets_the_plan_without_guessing_a_shorter_window() -> anyhow::Result<()> {
    let accounts = registry()?;
    let lease = accounts.choose_at(&json!({}), &json!({"runtime":"codex"}), 100)?;
    let mut host = adapter();
    let monthly = json!({"planType":"free","primary":{"usedPercent":12}});
    for row in update(&mut host, monthly) {
        lease.try_record_at(&row, 100)?;
    }
    let status = accounts.readiness_at(101);
    assert_eq!(status["codex"]["account"]["plan"], "free");
    assert!(status["codex"]["five_hour"].is_null());
    assert!(status["codex"]["weekly"].is_null());
    Ok(())
}

#[test]
fn model_exhaustion_and_incomplete_readings_leave_login_windows_intact() -> anyhow::Result<()> {
    let accounts = registry()?;
    let runtime = json!({"runtime":"codex"});
    let lease = accounts.choose_at(&json!({}), &runtime, 100)?;
    let mut host = adapter();
    let full = json!({"limitId":"codex","planType":"pro",
        "primary":{"usedPercent":6,"resetsAt":8000},
        "secondary":{"usedPercent":13,"resetsAt":9000}});
    for row in update(&mut host, full) {
        lease.try_record_at(&row, 100)?;
    }
    for id in [json!("synthetic_model"), json!(true), json!(1)] {
        let exhausted = json!({"limitId":id,"planType":"free",
            "primary":{"usedPercent":100,"resetsAt":8000},
            "secondary":{"usedPercent":100,"resetsAt":9000}});
        assert!(update(&mut host, exhausted).is_empty());
    }
    let patch = json!({"primary":{"usedPercent":27},"secondary":{"resetsAt":9100}});
    let rows = update(&mut host, patch);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["plan_type"], "pro");
    assert!(rows[0]["resets_at"].is_null());
    lease.try_record_at(&rows[0], 101)?;
    let status = accounts.readiness_at(102);
    assert_eq!(status["codex"]["weekly"]["used_percent"], 13);
    assert_eq!(status["codex"]["five_hour"]["used_percent"], 27);
    // With neither plan window exhausted, only the fallback hold applies.
    lease.try_record_at(&json!({"kind":"turn_failed","limit":true}), 102)?;
    assert!(accounts.choose_at(&json!({}), &runtime, 1901).is_err());
    assert!(accounts.choose_at(&json!({}), &runtime, 1902).is_ok());
    Ok(())
}

#[test]
fn omitted_positions_survive_and_explicit_nulls_clear_the_snapshot() {
    let mut host = adapter();
    let full = json!({"planType":"plus","primary":{"usedPercent":12,"windowDurationMins":90},
        "secondary":{"usedPercent":23}});
    assert_eq!(update(&mut host, full)[0]["window_minutes"], 90);
    let changed = update(&mut host, json!({"primary":{"usedPercent":13}}));
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0]["window_minutes"], 300);
    assert_eq!(changed[0]["plan_type"], "plus");
    let both = update(&mut host, json!({"planType":"go"}));
    assert_eq!(both[0]["window_minutes"], 43200);
    assert_eq!(both[1]["window_minutes"], 10080);
    assert_eq!(both[1]["used_percent"], 23);
    assert!(update(&mut host, json!({"secondary":null})).is_empty());
    let only = update(&mut host, json!({"planType":null}));
    assert_eq!(only.len(), 1);
    assert_eq!(only[0]["window_minutes"], 300);
    assert!(only[0]["plan_type"].is_null());
}

#[test]
fn only_changes_to_projected_windows_count_as_new_readings() {
    let mut host = adapter();
    let odd = json!({"limitId":false,"planType":"free",
        "primary":{"usedPercent":-2,"resetsAt":3600.8,"windowDurationMins":"bad"},
        "secondary":{"usedPercent":115,"resetsAt":0}});
    let rows = update(&mut host, odd);
    assert_eq!(rows[0]["used_percent"], 0.0);
    assert_eq!(rows[0]["window_minutes"], 43200);
    assert_eq!(rows[0]["resets_at"], "1970-01-01T01:00:00+00:00");
    assert_eq!(rows[1]["used_percent"], 100.0);
    assert!(rows[1]["resets_at"].is_null());
    let equivalent = json!({"limitId":"",
        "primary":{"usedPercent":-18,"resetsAt":3600,"windowDurationMins":43200},
        "secondary":{"usedPercent":111,"resetsAt":"3600","other":true}});
    assert!(update(&mut host, equivalent).is_empty());
    let invalid = json!({"primary":{"usedPercent":"4"},"secondary":{}});
    assert!(update(&mut host, invalid).is_empty());
    assert!(update(&mut host, json!({"planType":"pro"})).is_empty());
}

#[test]
fn first_notification_after_turn_start_replays_even_a_dropped_reading_once() {
    let mut host = adapter();
    let week = json!({"secondary":{"usedPercent":100}});
    drop(update(&mut host, week.clone()));
    assert!(update(&mut host, week.clone()).is_empty());
    host.receive(json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":"t"}}}));
    let duplicate = update(&mut host, week.clone());
    assert_eq!(duplicate.len(), 1);
    assert_eq!(duplicate[0]["used_percent"], 100);
    assert!(update(&mut host, week.clone()).is_empty());
    host.receive(json!({"method":"thread/started","params":{
        "thread":{"id":"child","parentThreadId":"root"}}}));
    host.receive(json!({"method":"turn/started","params":{"threadId":"child","turn":{"id":"c"}}}));
    assert!(update(&mut host, week).is_empty());
}
