//! Drive the managed supervisor. No turn relay, desktop, or external site.
use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use runner_rust::{state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::mpsc, task::yield_now, time::advance};

#[derive(Default)]
struct Hub {
    events: Option<mpsc::UnboundedReceiver<String>>,
    readiness: bool,
    reject_readiness: bool,
    reject_capability: bool,
    beats: Vec<Value>,
    polls: usize,
    reports: Vec<(String, Value)>,
    commands: Value,
}

type Shared = Arc<Mutex<Hub>>;

fn offered(beat: &Value) -> Option<usize> {
    beat["capabilities"]
        .as_array()?
        .iter()
        .position(|name| name == "browser_v1")
}

fn refuse(path: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":format!("body.{path}: extra")})),
    )
        .into_response()
}

async fn serve(
    State(shared): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let mut hub = shared.lock().unwrap();
    let body = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(events) = hub.events.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let events = stream::unfold(events, |mut events| async move {
                Some((Ok::<_, Infallible>(events.recv().await?), events))
            });
            return (
                [("content-type", "text/event-stream")],
                Body::from_stream(events),
            )
                .into_response();
        }
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/runners/desired" => json!({"features":{"readiness_browser":hub.readiness}}),
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runners/heartbeat" => {
            let beat: Value = serde_json::from_slice(&bytes).unwrap();
            let index = offered(&beat);
            let ready = beat["readiness"].get("browser").is_some();
            hub.beats.push(beat);
            if hub.reject_readiness && ready {
                return refuse("readiness.browser");
            }
            if hub.reject_capability
                && let Some(index) = index
            {
                return refuse(&format!("capabilities.{index}"));
            }
            json!({})
        }
        "/api/v2/runner-browser-commands" => {
            assert_eq!(uri.query(), Some("wait=25"));
            assert_eq!(headers["authorization"], "Bearer synthetic-runner");
            hub.polls += 1;
            json!({"commands":hub.commands.take()})
        }
        other => {
            let Some(id) = other
                .strip_prefix("/api/v2/runner-browser-commands/")
                .and_then(|path| path.strip_suffix("/report"))
            else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let key = format!("browser-report-{id}");
            assert_eq!(headers["idempotency-key"], key.as_str());
            let report: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(report.get("signed_in"), Some(&Value::Null));
            let retry = id == "open" && !hub.reports.iter().any(|(name, _)| name == id);
            hub.reports.push((id.into(), report));
            if retry {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            json!({})
        }
    };
    Json(body).into_response()
}

async fn until(hub: &Shared, condition: impl Fn(&Hub) -> bool) {
    let start = Instant::now();
    while !condition(&hub.lock().unwrap()) {
        assert!(start.elapsed() < Duration::from_secs(10), "hub stalled");
        yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn managed_browser_offer_commands_and_revocation() -> Result<()> {
    let (send, events) = mpsc::unbounded_channel();
    let hub = Arc::new(Mutex::new(Hub {
        events: Some(events),
        readiness: true,
        commands: json!([
            {"verb":"read"},
            {"id":"bad/path","profile":"a","verb":"read"},
            {"id":"open","profile":"a","verb":"open","args":{"url":"https://browser.invalid/"},"sites":["browser.invalid"]},
            {"id":"read","profile":"a","verb":"read"},
            {"id":"pin","profile":"a","verb":"click","args":{"ref":"e2"}},
            {"id":"after","profile":"a","verb":"read"},
            {"id":"other","profile":"b","verb":"read"},
            {"id":"deny","profile":"b","verb":"open","args":{"url":"https://other.invalid/"},"sites":["other.invalid"]},
            {"id":"blocked","profile":"b","verb":"fill","value":"sample-canary"},
            {"id":"late","profile":"b","verb":"close","expires_in":0.25},
            {"id":"invalid","profile":"../a","verb":"open"}
        ]),
        ..Hub::default()
    }));
    let app = Router::new().fallback(serve).with_state(hub.clone());
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let root = tempfile::tempdir()?;
    let path = root.path().join("config.json");
    let configure = |fixture: Value| {
        let config = json!({"synthetic":true,"url":url,"integrations":{"browser_fixture":fixture}});
        std::fs::write(&path, config.to_string()).unwrap();
    };
    configure(json!(false));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let run = supervisor::run(Config::open(&path)?, false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    let refresh = || {
        send.send("event: runner\ndata: {\"kind\":\"capacity\"}\n\n".into())
            .unwrap();
    };
    let exercise = async {
        until(&hub, |s| !s.beats.is_empty() && s.events.is_none()).await;
        configure(json!({"available":false}));
        refresh();
        until(&hub, |s| s.beats.len() == 2).await;
        {
            let mut lab = hub.lock().unwrap();
            for beat in &lab.beats {
                assert_eq!(offered(beat), None);
                assert_eq!(
                    beat["readiness"]["browser"],
                    json!({"chrome":false,"version":null,"open":0})
                );
            }
            assert_eq!(lab.polls, 0);
            lab.readiness = false;
        }
        configure(json!(true));
        refresh();
        // The first profile's report is retrying. The second can finish.
        until(&hub, |s| s.reports.len() == 6 && s.polls == 2).await;
        {
            let mut lab = hub.lock().unwrap();
            let beat = lab.beats.last().unwrap();
            assert!(offered(beat).is_some());
            assert!(beat["readiness"].get("browser").is_none());
            assert!(!lab.reports.iter().any(|(id, _)| id == "read"));
            lab.readiness = true;
        }
        // Let the failed report reach the client before advancing its retry.
        for _ in 0..25 {
            yield_now().await;
        }
        advance(Duration::from_secs(2)).await;
        until(&hub, |s| s.reports.len() == 10).await;
        {
            let lab = hub.lock().unwrap();
            let reports = &lab.reports;
            let get = |id: &str| &reports.iter().find(|(name, _)| name == id).unwrap().1;
            assert_eq!(get("other")["error"], "session_lost");
            assert_eq!(get("deny")["error"], "not_on_site");
            assert_eq!(get("blocked")["error"], "bad_request");
            assert_eq!(get("invalid")["error"], "bad_request");
            assert_eq!(get("late")["error"], "browser_timeout");
            assert!(!format!("{reports:?}").contains("sample-canary"));
            assert_eq!(get("open")["title"], "Notebook");
            assert!(
                get("read")["text"]
                    .as_str()
                    .unwrap()
                    .contains("(unchecked)")
            );
            assert!(get("after")["text"].as_str().unwrap().contains("(checked)"));
            assert_eq!(reports[6].1, *get("open"));
            assert_eq!(
                reports[6..]
                    .iter()
                    .map(|r| r.0.as_str())
                    .collect::<Vec<_>>(),
                ["open", "read", "pin", "after"]
            );
        }
        refresh();
        until(&hub, |s| s.beats.len() >= 4).await;
        {
            let lab = hub.lock().unwrap();
            assert_eq!(
                lab.beats[3]["readiness"]["browser"],
                json!({"chrome":true,"version":"synthetic-1","open":1})
            );
        }
        configure(json!(false));
        refresh();
        until(&hub, |s| s.beats.len() >= 5).await;
        {
            let mut lab = hub.lock().unwrap();
            assert!(offered(&lab.beats[4]).is_none());
            assert_eq!(lab.beats[4]["readiness"]["browser"]["open"], 0);
            lab.reject_readiness = true;
        }
        configure(json!(true));
        refresh();
        until(&hub, |s| s.beats.len() >= 7 && s.polls == 3).await;
        {
            let mut lab = hub.lock().unwrap();
            assert_eq!(lab.beats[5]["readiness"]["browser"]["chrome"], true);
            let fallback = &lab.beats[6];
            assert!(offered(fallback).is_some());
            assert!(fallback["readiness"].get("browser").is_none());
            lab.reject_capability = true;
        }
        refresh();
        until(&hub, |s| s.beats.len() >= 9).await;
        for _ in 0..25 {
            yield_now().await;
        }
        advance(Duration::from_secs(6)).await;
        for _ in 0..25 {
            yield_now().await;
        }
        let lab = hub.lock().unwrap();
        assert!(offered(&lab.beats[7]).is_some());
        assert!(offered(&lab.beats[8]).is_none());
        assert_eq!(lab.polls, 3);
    };
    let result = tokio::select! {
        done = &mut run => panic!("unexpected exit {done:?}"),
        _ = exercise => {
            stop.send(()).unwrap();
            run.await
        }
    };
    server.abort();
    result
}
