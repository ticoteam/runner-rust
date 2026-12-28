//! Keep each lease alive while changing only its heartbeat permissions.
use anyhow::Result;
use axum::body::{Body, Bytes};
use axum::extract::{OriginalUri, State};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use futures_util::{StreamExt, stream};
use reqwest::{Client, RequestBuilder};
use runner_rust::hub::{Heartbeat, Hub};
use runner_rust::integrations::{Integrations, Lease};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);
const GRANT: &str = "/api/v2/runners/me/browser-exit/tunnels";
const MODEL: &str = "/api/v2/runners/me/browser-exit/tunnels/example/v1/messages";
const BOTH: &[&str] = &["writer", "reader"];

struct Call {
    path: String,
    body: Value,
    reply: oneshot::Sender<Response>,
}

async fn hub(
    State(calls): State<mpsc::Sender<Call>>,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<Value>,
) -> Response {
    let (reply, response) = oneshot::channel();
    let call = Call {
        path: uri.path().to_owned(),
        body,
        reply,
    };
    calls.send(call).await.unwrap();
    response.await.unwrap()
}

struct Fixture {
    services: Integrations,
    client: Client,
    calls: mpsc::Receiver<Call>,
    _root: TempDir,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let (tx, calls) = mpsc::channel(8);
        let app = Router::new().fallback(hub).with_state(tx);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let root = tempfile::tempdir()?;
        let fixture = Self {
            services: Integrations::new(Hub::new(&origin)?, root.path())?,
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            calls,
            _root: root,
        };
        fixture.permissions(true, true, BOTH);
        Ok(fixture)
    }

    fn permissions(&self, model: bool, browser: bool, bots: &[&str]) {
        self.services.heartbeat(&Heartbeat {
            model_exit: Some(model),
            browser_exit: Some(browser),
            browser_exit_bots: Some(bots.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        });
    }

    async fn turn(&self, bot: &str) -> Result<Lease> {
        let config = json!({"synthetic_integrations":{
            "bot":bot, "browser":true, "model":"claude", "gateway":true
        }});
        self.services.start_turn(bot, &config).await
    }

    fn post(&self, lease: &Lease, path: &str) -> RequestBuilder {
        let env = lease.environment();
        self.client
            .post(format!("{}/{path}", env["SYNTHETIC_RELAY_URL"]))
            .bearer_auth(&env["SYNTHETIC_RELAY_TOKEN"])
            .json(&json!({}))
    }

    async fn expect(&mut self, path: &str) -> Call {
        let call = self.calls.recv().await.unwrap();
        assert_eq!(call.path, path);
        call
    }
}

fn tunnel() -> Response {
    Json(json!({"tunnel_id":"example"})).into_response()
}

fn page(title: &str) -> Response {
    Json(json!({"page":{"title":title,"elements":[]}})).into_response()
}

#[tokio::test]
async fn model_revocation_cancels_pending_grant_before_dispatch() -> Result<()> {
    timeout(WAIT, async {
        let mut f = Fixture::new().await?;
        let turn = f.turn("writer").await?;
        for wait_for_drop in [true, false] {
            let old = tokio::spawn(f.post(&turn, "v1/messages").send());
            let mut grant = f.expect(GRANT).await;
            assert_eq!(grant.body["kind"], "model");

            // No yield between heartbeats. Checking only the latest value
            // would miss the revocation and keep waiting on the grant.
            f.permissions(false, true, BOTH);
            f.permissions(true, true, BOTH);
            if wait_for_drop {
                grant.reply.closed().await;
                assert!(grant.reply.send(tunnel()).is_err());
            } else {
                let _ = grant.reply.send(tunnel());
            }
            tokio::select! {
                result = old => assert_eq!(result??.status(), 502),
                _ = f.calls.recv() => panic!("unexpected hub request after revocation"),
            }
            assert!(f.calls.try_recv().is_err());
        }

        let fresh = tokio::spawn(f.post(&turn, "v1/messages").send());
        f.expect(GRANT).await.reply.send(tunnel()).unwrap();
        let dispatch = f.expect(MODEL).await;
        dispatch.reply.send("fresh".into_response()).unwrap();
        assert_eq!(fresh.await??.text().await?, "fresh");
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn browser_revocation_preserves_prior_tabs_and_unaffected_grants() -> Result<()> {
    timeout(WAIT, async {
        let mut f = Fixture::new().await?;
        let writer = f.turn("writer").await?;
        let reader = f.turn("reader").await?;
        let open = |f: &Fixture, lease: &Lease| {
            let command = json!({"verb":"open","url":"https://sample.invalid","new_tab":true});
            tokio::spawn(f.post(lease, "browser").json(&command).send())
        };
        let first = open(&f, &writer);
        f.expect(GRANT).await.reply.send(page("First")).unwrap();
        first.await??.error_for_status()?;
        let old = open(&f, &writer);
        let mut revoked = f.expect(GRANT).await;
        assert_eq!(revoked.body["bot"], "writer");
        let other = open(&f, &reader);
        let allowed = f.expect(GRANT).await;
        assert_eq!(allowed.body["bot"], "reader");

        f.permissions(true, true, &["reader"]);
        f.permissions(true, true, BOTH);
        revoked.reply.closed().await;
        assert!(revoked.reply.send(page("Late")).is_err());
        assert_eq!(old.await??.status(), 502);
        allowed.reply.send(page("Other")).unwrap();
        other.await??.error_for_status()?;

        // Also race a valid reply against a global disable and restore.
        let pending = open(&f, &writer);
        let grant = f.expect(GRANT).await;
        f.permissions(true, false, BOTH);
        f.permissions(true, true, BOTH);
        let _ = grant.reply.send(page("Obsolete"));
        assert_eq!(pending.await??.status(), 502);

        for (lease, title) in [(&writer, "First"), (&reader, "Other")] {
            let tabs: Value = f
                .post(lease, "browser")
                .json(&json!({"verb":"tabs"}))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            assert_eq!(tabs["tabs"].as_array().unwrap().len(), 1);
            assert_eq!(tabs["tabs"][0]["title"], title);
        }
        Ok(())
    })
    .await?
}

async fn start_stream(
    call: Call,
    request: tokio::task::JoinHandle<reqwest::Result<reqwest::Response>>,
) -> Result<(reqwest::Response, oneshot::Sender<()>)> {
    const FIRST: &[u8] = b"data: first\n\n";
    let (finish, wait) = oneshot::channel();
    let first = stream::iter([Ok::<_, Infallible>(Bytes::from_static(FIRST))]);
    let last = stream::once(async move {
        let _ = wait.await;
        Ok(Bytes::from_static(b"data: last\n\n"))
    });
    let response = Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(first.chain(last)))?;
    call.reply.send(response).unwrap();
    let mut response = request.await??.error_for_status()?;
    let mut bytes = Vec::new();
    while bytes.len() < FIRST.len() {
        bytes.extend_from_slice(&response.chunk().await?.unwrap());
    }
    assert_eq!(bytes, FIRST);
    Ok((response, finish))
}

#[tokio::test]
async fn model_revocation_interrupts_only_the_model_stream() -> Result<()> {
    timeout(WAIT, async {
        let mut f = Fixture::new().await?;
        let turn = f.turn("writer").await?;
        let model = tokio::spawn(f.post(&turn, "v1/messages").send());
        f.expect(GRANT).await.reply.send(tunnel()).unwrap();
        let (mut model, mut cancelled) = start_stream(f.expect(MODEL).await, model).await?;
        let gateway = tokio::spawn(f.post(&turn, "chat/completions").send());
        let call = f.expect("/api/v2/chat/completions").await;
        let (gateway, finish) = start_stream(call, gateway).await?;

        f.permissions(false, true, BOTH);
        f.permissions(true, true, BOTH);
        assert!(model.chunk().await.is_err());
        cancelled.closed().await;
        finish.send(()).unwrap();
        assert_eq!(gateway.text().await?, "data: last\n\n");
        Ok(())
    })
    .await?
}
