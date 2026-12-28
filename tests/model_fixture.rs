//! The hub owns every socket and both fake provider endpoints on one loopback port.
use anyhow::Result;
use axum::{
    Json, Router,
    body::Body,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::stream;
use runner_rust::{state::Config, supervisor};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    time::timeout,
};

const LINK: &str = "/api/v2/runners/me/browser-exit/ws";
const TUNNELS: &str = "/api/v2/runners/me/browser-exit/tunnels";
const OFFERS: [&str; 3] = [
    "model_exit_v1",
    "model_exit_claude_v1",
    "model_exit_codex_v1",
];
type Upgrade = (Uri, HeaderMap, WebSocket);

struct Lab {
    stream: Mutex<Option<mpsc::UnboundedReceiver<String>>>,
    beats: mpsc::UnboundedSender<(Value, oneshot::Sender<Value>)>,
    sockets: mpsc::UnboundedSender<Upgrade>,
    calls: Mutex<Vec<Value>>,
}

type Shared = Arc<Lab>;

async fn hub(State(lab): State<Shared>, uri: Uri) -> Response {
    match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(rx) = lab.stream.lock().unwrap().take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let events = stream::unfold(rx, |mut rx| async move {
                Some((Ok::<_, Infallible>(rx.recv().await?), rx))
            });
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(events),
            )
                .into_response()
        }
        "/api/v2/runners/assignments" => Json(json!([])).into_response(),
        "/api/v2/runners/desired" => Json(json!({})).into_response(),
        "/api/v2/jobs/claim" => Json(json!({"attempt":null})).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn heartbeat(State(lab): State<Shared>, Json(beat): Json<Value>) -> Json<Value> {
    let (reply, receive) = oneshot::channel();
    lab.beats.send((beat, reply)).unwrap();
    Json(receive.await.unwrap())
}

async fn upgrade(
    State(lab): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| async move {
        let _ = lab.sockets.send((uri, headers, socket));
    })
}

async fn redeem(State(lab): State<Shared>, Json(data): Json<Value>) -> Json<Value> {
    let receipt = match data["tunnel_id"].as_str() {
        Some("first" | "short") => json!({"provider":"claude","synthetic":true}),
        Some("second") => json!({"provider":"codex","synthetic":true}),
        Some("untagged") => json!({"provider":"claude"}),
        _ => Value::Null,
    };
    lab.calls.lock().unwrap().push(data);
    Json(receipt)
}

async fn provider(
    State(lab): State<Shared>,
    Path(name): Path<String>,
    Json(data): Json<Value>,
) -> Json<Value> {
    lab.calls.lock().unwrap().push(json!([name, data]));
    Json(json!({
        "status":200,
        "headers":{"content-type":"application/json","x-request-id":"sample","x-hidden":"omit"},
        "body":"{\"ok\":true}"
    }))
}

async fn open(
    lab: &Lab,
    control: &mut WebSocket,
    sockets: &mut mpsc::UnboundedReceiver<Upgrade>,
    id: &str,
    ticket: String,
) -> Result<(WebSocket, Value)> {
    let notice = json!({"op":"open","kind":"model","id":id,"ticket":ticket});
    control
        .send(Message::Text(notice.to_string().into()))
        .await?;
    let (uri, headers, mut socket) = sockets.recv().await.unwrap();
    assert_eq!(uri.path(), format!("{TUNNELS}/{id}/exit"));
    assert_eq!(uri.query().unwrap(), format!("ticket={ticket}"));
    assert!(!headers.contains_key("authorization"));
    let Message::Text(ack) = socket.recv().await.unwrap()? else {
        panic!("expected model acknowledgment");
    };
    assert_eq!(
        *lab.calls.lock().unwrap(),
        [json!({"tunnel_id":id,"ticket":ticket})]
    );
    Ok((socket, serde_json::from_str(&ack)?))
}

async fn exchange(
    lab: &Lab,
    control: &mut WebSocket,
    sockets: &mut mpsc::UnboundedReceiver<Upgrade>,
    name: &str,
) -> Result<()> {
    let (id, ticket, host, path, field) = match name {
        "claude" => (
            "first",
            "a".repeat(64),
            "api.anthropic.com",
            "/v1/messages?beta=true",
            "anthropic-version",
        ),
        "codex" => (
            "second",
            "b".repeat(64),
            "chatgpt.com",
            "/backend-api/codex/responses/compact",
            "originator",
        ),
        _ => unreachable!(),
    };
    let (mut socket, ack) = open(lab, control, sockets, id, ticket).await?;
    assert_eq!(ack, json!({"ok":true}));

    // Provider names and hosts are fixture data inside binary messages.
    let body = r#"{"input":"sample"}"#;
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\n\
         Content-Type: application/json\r\n{field}: fixture\r\nX-Hidden: omit\r\n\r\n",
        body.len()
    );
    for bytes in [head.as_bytes(), body.as_bytes(), &[]] {
        socket.send(Message::Binary(bytes.to_vec().into())).await?;
    }
    let mut response = Vec::new();
    loop {
        match socket.recv().await.unwrap()? {
            Message::Binary(bytes) => response.extend_from_slice(&bytes),
            Message::Close(_) => break,
            other => panic!("unexpected model reply {other:?}"),
        }
    }
    let response = String::from_utf8(response)?;
    let (head, chunks) = response.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    assert_eq!(lines.next(), Some("HTTP/1.1 200 OK"));
    let mut fields: Vec<_> = lines.map(str::to_ascii_lowercase).collect();
    fields.sort();
    assert_eq!(
        fields,
        [
            "connection: close",
            "content-type: application/json",
            "transfer-encoding: chunked",
            "x-request-id: sample"
        ]
    );
    assert_eq!(chunks, "B\r\n{\"ok\":true}\r\n0\r\n\r\n");
    let mut calls = lab.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1],
        json!([name, {
            "path":path,
            "headers":{"content-type":"application/json",(field):"fixture"},
            "body":{"input":"sample"}
        }])
    );
    calls.clear();
    Ok(())
}

async fn open_page(
    control: &mut WebSocket,
    sockets: &mut mpsc::UnboundedReceiver<Upgrade>,
    id: &str,
    ticket: &str,
    valid: bool,
) -> Result<WebSocket> {
    let mut notice =
        json!({"op":"open","id":id,"ticket":ticket,"host":"browser.invalid","port":80});
    if !valid {
        notice["kind"] = json!("browser");
        notice["host"] = json!("absent.invalid");
    }
    control
        .send(Message::Text(notice.to_string().into()))
        .await?;
    let (uri, headers, mut data) = sockets.recv().await.unwrap();
    assert_eq!(uri.path(), format!("{TUNNELS}/{id}/exit"));
    assert_eq!(uri.query().unwrap(), format!("ticket={ticket}"));
    assert!(!headers.contains_key("authorization"));
    let Message::Text(ack) = data.recv().await.unwrap()? else {
        panic!("missing page receipt")
    };
    let receipt: Value = serde_json::from_str(&ack)?;
    assert_eq!(receipt["ok"], valid);
    Ok(data)
}

async fn pages(
    control: &mut WebSocket,
    sockets: &mut mpsc::UnboundedReceiver<Upgrade>,
) -> Result<WebSocket> {
    let other = json!({"op":"open","kind":"model","id":"crossed","ticket":"0".repeat(64)});
    control
        .send(Message::Text(other.to_string().into()))
        .await?;
    let mut wrong = open_page(control, sockets, "wrong", &"1".repeat(64), false).await?;
    assert!(matches!(wrong.recv().await, Some(Ok(Message::Close(_)))));
    for (id, path, status, body) in [
        ("2", "/details", "200 OK", "Details\nSample note\n"),
        (
            "3",
            "/",
            "200 OK",
            "Notebook\nTopic\nPinned\nDetails\nImport\n",
        ),
        ("4", "/missing", "400 Bad Request", ""),
    ] {
        let mut data = open_page(control, sockets, id, &id.repeat(64), true).await?;
        for piece in [
            format!("GET {path} HTTP/1.1\r\n"),
            "Host: browser.invalid\r\n\r\n".to_string(),
        ] {
            data.send(Message::Binary(piece.into_bytes().into()))
                .await?;
        }
        let Message::Binary(reply) = data.recv().await.unwrap()? else {
            panic!("missing fixture reply")
        };
        assert_eq!(
            std::str::from_utf8(&reply)?,
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        );
        assert!(matches!(data.recv().await, Some(Ok(Message::Close(_)))));
    }
    open_page(control, sockets, "pending", &"5".repeat(64), true).await
}

#[tokio::test]
async fn managed_browser_selection_reads_only_fixed_pages_and_cancels_pending_reads() -> Result<()>
{
    run(true).await
}

#[tokio::test]
async fn managed_model_fixture_requires_selection_and_stops_on_removal() -> Result<()> {
    run(false).await
}

async fn run(browser: bool) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let (hints, events) = mpsc::unbounded_channel();
    let (beats, mut offers) = mpsc::unbounded_channel();
    let (upgrades, mut sockets) = mpsc::unbounded_channel();
    let lab = Arc::new(Lab {
        stream: Mutex::new(Some(events)),
        beats,
        sockets: upgrades,
        calls: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/api/v2/runners/heartbeat", post(heartbeat))
        .route(LINK, get(upgrade))
        .route(&format!("{TUNNELS}/{{id}}/exit"), get(upgrade))
        .route(&format!("{TUNNELS}/redeem"), post(redeem))
        .route("/api/v2/synthetic/model/{provider}", post(provider))
        .fallback(hub)
        .with_state(lab.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    let configure = |enabled: bool| {
        let data = json!({"synthetic":true,"url":url,
            "integrations":{"model_exit_fixture":enabled && !browser,"browser_exit_fixture":enabled && browser}});
        std::fs::write(&path, data.to_string()).unwrap();
    };
    configure(false);
    let hint = || {
        hints
            .send("event: runner\ndata: {\"kind\":\"capacity\"}\n\n".to_owned())
            .unwrap();
    };
    let (stop, stopped) = oneshot::channel();
    let run = supervisor::run(Config::open(&path)?, false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    let exercise = async {
        // The first response selects an unoffered fixture. The second accepts
        // the offer without selecting it. Only the third can start a link.
        for (enabled, selected) in [(false, true), (true, false), (true, true)] {
            let (beat, reply) = offers.recv().await.unwrap();
            let names = beat["capabilities"].as_array().unwrap();
            for name in OFFERS {
                assert_eq!(
                    names.iter().any(|n| n == name),
                    enabled && !browser,
                    "{name}"
                );
            }
            assert_eq!(
                names.iter().any(|n| n == "browser_exit_v1"),
                enabled && browser
            );
            assert!(sockets.is_empty());
            reply
                .send(json!({"model_exit":selected,"browser_exit":selected}))
                .unwrap();
            if !enabled {
                configure(true);
            }
            if !enabled || !selected {
                hint();
            }
        }
        let (uri, headers, mut control) = sockets.recv().await.unwrap();
        assert_eq!(uri.path(), LINK);
        assert_eq!(headers["authorization"], "Bearer synthetic-runner");
        if browser {
            assert!(!headers.contains_key("x-tico-exit-kind"));
            let mut pending = pages(&mut control, &mut sockets).await?;
            hint();
            let (_, reply) = offers.recv().await.unwrap();
            reply.send(json!({"browser_exit":false})).unwrap();
            for socket in [&mut control, &mut pending] {
                assert!(matches!(
                    socket.recv().await,
                    None | Some(Err(_) | Ok(Message::Close(_)))
                ));
            }
            assert!(lab.calls.lock().unwrap().is_empty());
            return Ok(());
        }
        assert_eq!(headers["x-tico-exit-kind"], "model");
        for name in ["claude", "codex"] {
            exchange(&lab, &mut control, &mut sockets, name).await?;
        }
        let (mut refused, ack) =
            open(&lab, &mut control, &mut sockets, "untagged", "c".repeat(64)).await?;
        assert_eq!(ack, json!({"ok":false,"error":"model_exit_unavailable"}));
        assert!(matches!(refused.recv().await, Some(Ok(Message::Close(_)))));
        assert_eq!(lab.calls.lock().unwrap().len(), 1);
        lab.calls.lock().unwrap().clear();

        // A valid JSON value in the first frame still needs its declared length.
        let (mut short, ack) =
            open(&lab, &mut control, &mut sockets, "short", "d".repeat(64)).await?;
        assert_eq!(ack, json!({"ok":true}));
        let partial =
            b"POST /v1/messages HTTP/1.1\r\nHost: api.anthropic.com\r\nContent-Length: 3\r\n\r\n{}";
        short
            .send(Message::Binary(partial.as_slice().into()))
            .await?;
        short.send(Message::Binary(Default::default())).await?;
        let Message::Text(reason) = short.recv().await.unwrap()? else {
            panic!("expected incomplete request refusal");
        };
        assert_eq!(
            serde_json::from_str::<Value>(&reason)?,
            json!({"ok":false,"error":"model_exit_bad_request"})
        );
        assert!(matches!(short.recv().await, Some(Ok(Message::Close(_)))));
        assert_eq!(lab.calls.lock().unwrap().len(), 1);
        hint();
        let (_, reply) = offers.recv().await.unwrap();
        reply.send(json!({"model_exit":false})).unwrap();
        assert!(matches!(
            control.recv().await,
            None | Some(Err(_) | Ok(Message::Close(_)))
        ));
        assert!(sockets.is_empty());
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::select! {
        done = &mut run => panic!("early supervisor exit: {done:?}"),
        result = timeout(Duration::from_secs(10), exercise) => {
            result??;
            stop.send(()).unwrap();
            run.await
        }
    };
    server.abort();
    result
}
