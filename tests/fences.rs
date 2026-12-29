use anyhow::Result;
use runner_rust::{
    delivery::{Delivery, LeaseLost, Receipt},
    state::{self, Config},
};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn refused_upload_is_not_an_unbounded_retry_and_lease_fence_survives_reopen() -> Result<()> {
    let root = tempfile::tempdir()?;
    let outbox = Delivery::default();
    let stream = outbox.start(root.path(), "test", |_| async { Ok(Receipt::Refused) })?;
    stream.append("message", json!({"text":"fixture"})).await?;
    let result = tokio::time::timeout(Duration::from_secs(3), stream.finish()).await?;
    assert!(result.is_err());
    outbox.retire(root.path(), "test")?;
    let next = Delivery::default();
    next.recover(root.path(), |_| async { panic!("retired output was sent") })
        .await?;
    assert!(
        matches!(next.start(root.path(),"test",|_|async{Ok(Receipt::Ack(1))}),Err(e) if e.is::<LeaseLost>())
    );
    Ok(())
}

#[test]
fn state_scope_separates_principals_plans_threads_and_generations() -> Result<()> {
    let a = json!({"bot":"ops","conversation":{"id":"chat"},"lane":"main","subscriptions":[{"revision":1}]});
    let c = json!({"runtime":"codex","model":"fixture","profile":"test"});
    let key = state::session(&a, &c);
    for name in [
        "principal",
        "conversation",
        "bot_session_epoch",
        "session_epoch",
        "session_fence",
        "subscriptions",
        "lane",
    ] {
        let mut other = a.clone();
        other[name] = json!("changed");
        assert_ne!(state::session(&other, &c), key);
    }
    for name in [
        "runtime",
        "model",
        "profile",
        "subscription",
        "source",
        "reasoning_effort",
    ] {
        let mut other = c.clone();
        other[name] = json!("changed");
        assert_ne!(state::session(&a, &other), key);
    }
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("runner.json");
    state::write(
        &path,
        &json!({"url":"http://127.0.0.1:8081","synthetic":true}),
    )?;
    let root = Config::open(&path)?.store()?;
    let lock = root.acquire()?;
    assert!(root.acquire().is_err());
    drop(lock);
    root.acquire()?;
    state::write(
        &path,
        &json!({"url":"http://127.0.0.1:8081","synthetic":false}),
    )?;
    assert!(Config::open(&path).is_err());
    Ok(())
}
