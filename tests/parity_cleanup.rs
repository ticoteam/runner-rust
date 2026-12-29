//! Cleanup parity: immediate voice-wait wakeup on relay lease drop, browser
//! permission revocation during navigation.
use anyhow::Result;
use axum::{Json, Router, routing::post};
use runner_rust::{
    hub::{Heartbeat, Hub},
    integrations::Integrations,
};
use serde_json::json;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::tempdir;
use tokio::{
    net::TcpListener,
    sync::oneshot,
    time::{Instant, timeout},
};

#[tokio::test]
async fn relay_voice_wait_wakes_immediately_when_lease_drops() -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let app = Router::new().fallback(move || {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            Json(json!({"call_voice":{"text":"late"}}))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempdir()?;
    let services = Integrations::new(Hub::new(&origin)?, root.path())?;
    let lease = services
        .start_turn(
            "voice-turn",
            &json!({"synthetic_integrations":{"voice":"call-1"}}),
        )
        .await?;
    let url = format!(
        "{}/voice/inputs",
        lease.environment()["SYNTHETIC_RELAY_URL"]
    );
    let token = lease.environment()["SYNTHETIC_RELAY_TOKEN"].clone();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let start = Instant::now();
    let pending = tokio::spawn(async move {
        client
            .post(url)
            .bearer_auth(token)
            .json(&json!({"phase":"busy","wait":true}))
            .send()
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(lease);
    let outcome = timeout(Duration::from_secs(1), pending).await??;
    assert!(
        outcome.is_err() || !outcome.unwrap().status().is_success(),
        "dropped lease must not succeed"
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "voice wait stalled instead of waking on lease drop"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn browser_permission_revocation_cancels_inflight_tunnel_grant() -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let (entered_tx, entered_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let gates = Arc::new(Mutex::new((Some(entered_tx), Some(release_rx))));
    let app = Router::new().route(
        "/api/v2/runners/me/browser-exit/tunnels",
        post(move || {
            let gates = gates.clone();
            async move {
                let (entered, release) = {
                    let mut g = gates.lock().unwrap();
                    (g.0.take(), g.1.take())
                };
                if let Some(tx) = entered {
                    let _ = tx.send(());
                }
                if let Some(rx) = release {
                    let _ = rx.await;
                }
                Json(json!({"page":{"title":"Late","elements":[]}}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempdir()?;
    let services = Integrations::new(Hub::new(&origin)?, root.path())?;
    let lease = services
        .start_turn(
            "nav-turn",
            &json!({"synthetic_integrations":{"browser":true,"bot":"ops"}}),
        )
        .await?;
    let url = format!("{}/browser", lease.environment()["SYNTHETIC_RELAY_URL"]);
    let token = lease.environment()["SYNTHETIC_RELAY_TOKEN"].clone();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let nav = tokio::spawn(async move {
        client
            .post(url)
            .bearer_auth(token)
            .json(&json!({"verb":"open","url":"https://site.invalid/"}))
            .send()
            .await
    });
    timeout(Duration::from_secs(2), entered_rx).await??;
    // Revoke browser exit for this bot while the tunnel grant is still pending.
    services.heartbeat(&Heartbeat {
        browser_exit: Some(true),
        browser_exit_bots: Some(vec!["other".into()]),
        ..Heartbeat::default()
    });
    let reply = timeout(Duration::from_secs(2), nav).await???;
    assert_eq!(reply.status(), 502);
    drop(release_tx);
    drop(lease);
    server.abort();
    Ok(())
}
