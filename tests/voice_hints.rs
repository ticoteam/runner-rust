//! Drive one resident call through hints, a lost event stream and a reconnect.
//! The hub is a loopback fixture and the provider is the synthetic child. Every
//! limit leaves a wide margin between the 400 ms poll and the 3 s backup read.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    convert::Infallible,
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::{
    process::{Child, Command},
    sync::mpsc,
    time::{sleep, timeout},
};

const PROMPT: Duration = Duration::from_secs(1);
const BACKUP: Duration = Duration::from_millis(2500);
const PATIENT: Duration = Duration::from_secs(20);

struct Read {
    at: Instant,
    phase: String,
    key: String,
}

#[derive(Default)]
struct Hub {
    claim: Option<Value>,
    started: usize,
    complete: Option<Value>,
    reads: Vec<Read>,
    rows: Vec<Value>,
    question: Option<String>,
    closed: bool,
    /// Answer this many input reads with 503.
    faults: usize,
    /// The open event stream. Dropping the sender ends its body.
    line: Option<mpsc::UnboundedSender<Bytes>>,
    down: bool,
    seq: i64,
    /// The cursor each event stream asked to resume from.
    opened: Vec<Option<i64>>,
    refuse_hints: bool,
    hold_heartbeat: bool,
    holding: bool,
}

type Shared = Arc<Mutex<Hub>>;

fn refusal(status: StatusCode, code: &str, detail: String) -> Response {
    let body = json!({"error":{"code":code,"detail":detail}});
    (status, Json(body)).into_response()
}

impl Hub {
    fn stream(&mut self, query: &str) -> Response {
        if self.down {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let after = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("after="))
            .map(|cursor| cursor.parse().unwrap());
        self.opened.push(after);
        self.seq = self.seq.max(1);
        let ready = json!({"seq":self.seq,"after":after});
        let (send, receive) = mpsc::unbounded_channel::<Bytes>();
        send.send(format!("event: ready\ndata: {ready}\n\n").into())
            .unwrap();
        self.line = Some(send);
        let body = futures_util::stream::unfold(receive, |mut receive| async move {
            let frame = receive.recv().await?;
            Some((Ok::<_, Infallible>(frame), receive))
        });
        (
            [("content-type", "text/event-stream")],
            Body::from_stream(body),
        )
            .into_response()
    }

    fn inputs(&mut self, phase: &str, headers: &HeaderMap) -> Response {
        assert_eq!(self.started, 1);
        assert!(matches!(phase, "voice=busy" | "voice=ready"));
        self.reads.push(Read {
            at: Instant::now(),
            phase: phase.to_owned(),
            key: headers["idempotency-key"].to_str().unwrap().to_owned(),
        });
        if self.faults > 0 {
            self.faults -= 1;
            return refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                String::new(),
            );
        }
        let turn = self
            .question
            .as_ref()
            .map(|id| json!({"id":id,"text":format!("Ask {id}"),"notes":"synthetic context"}));
        Json(json!({"call_voice":{"closed":self.closed,"turn":turn}})).into_response()
    }

    fn post(&mut self, path: &str, query: &str, headers: &HeaderMap, body: &Value) -> Response {
        let answer = match path {
            "runners/heartbeat" => {
                let offered = body["capabilities"].as_array().unwrap();
                if self.refuse_hints
                    && let Some(index) = offered.iter().position(|v| v == "voice_inputs_v1")
                {
                    return refusal(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "validation",
                        format!("body.capabilities.{index}: unknown"),
                    );
                }
                json!({"turns_at_once":1})
            }
            "jobs/claim" => json!({"attempt":self.claim.take()}),
            "attempts/demo/start-place" => json!({"reserved":true}),
            "attempts/demo/started" => {
                self.started += 1;
                json!({"started":true})
            }
            "attempts/demo/inputs" => return self.inputs(query, headers),
            "attempts/demo/events" => {
                for row in body["events"].as_array().unwrap() {
                    assert_eq!(row["seq"], self.rows.len() + 1);
                    self.rows.push(row.clone());
                }
                json!({"ack_seq":self.rows.len()})
            }
            "attempts/demo/renew" => json!({"lease_seconds":60}),
            "attempts/demo/complete" => {
                assert_eq!(body["last_seq"], self.rows.len());
                assert!(self.complete.replace(body.clone()).is_none());
                json!({"accepted":true})
            }
            _ => json!({}),
        };
        Json(answer).into_response()
    }

    fn answers(&self) -> Vec<&str> {
        self.rows
            .iter()
            .filter(|row| row["kind"] == "message")
            .map(|row| row["payload"]["voice_turn"].as_str().unwrap())
            .collect()
    }
}

async fn respond(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().strip_prefix("/api/v2/").unwrap_or_default();
    let query = uri.query().unwrap_or_default();
    if method == Method::GET {
        return match path {
            "runners/me/events" => shared.lock().unwrap().stream(query),
            "runners/assignments" => Json(json!([])).into_response(),
            "runners/desired" => Json(json!({})).into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        };
    }
    if path == "runners/heartbeat" {
        loop {
            {
                let mut hub = shared.lock().unwrap();
                if !hub.hold_heartbeat {
                    break;
                }
                hub.holding = true;
            }
            sleep(Duration::from_millis(10)).await;
        }
    }
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    shared.lock().unwrap().post(path, query, &headers, &body)
}

struct Call {
    _root: tempfile::TempDir,
    shared: Shared,
    server: tokio::task::JoinHandle<()>,
    child: Child,
}

impl Drop for Call {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Call {
    async fn start(runtime: &str, hub: Hub) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let config = root.path().join("runner.json");
        let subscription = json!({"id":"fixture","revision":1,"runtime":runtime});
        let mut registered = subscription.clone();
        registered["active"] = json!(true);
        std::fs::write(
            &config,
            json!({"synthetic":true,"url":url,"capacity":1,
                "integrations":{"accounts":{"subscriptions":[registered]}}})
            .to_string(),
        )?;
        let claim = json!({"id":"demo","bot":"speaker","lane":"call","lease_seconds":60,
            "conversation":{"id":"room"},"subscriptions":[subscription],
            "config":{"runtime":runtime,"model":"synthetic","synthetic_case":"voice"},
            "message":{"sender_id":"keeper","body":"Warm up",
                "refs":{"live_meeting":{"voice_call":"session"}}}});
        let shared = Arc::new(Mutex::new(Hub {
            claim: Some(claim),
            ..hub
        }));
        let app = Router::new().fallback(respond).with_state(shared.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let child = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .arg("--config")
            .arg(config)
            .args(["run", "--once"])
            .spawn()?;
        Ok(Self {
            _root: root,
            shared,
            server,
            child,
        })
    }

    fn hub(&self) -> MutexGuard<'_, Hub> {
        self.shared.lock().unwrap()
    }

    async fn until<T>(
        &self,
        limit: Duration,
        what: &str,
        mut probe: impl FnMut(&Hub) -> Option<T>,
    ) -> Result<T> {
        timeout(limit, async {
            loop {
                let found = probe(&self.hub());
                if let Some(value) = found {
                    return value;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .with_context(|| format!("missing {what}"))
    }

    /// Return just after a read which waited for the backup deadline.
    async fn backed_off(&self) -> Result<usize> {
        let from = self.hub().reads.len();
        self.until(PATIENT, "backup read", |hub| {
            let [.., before, last] = hub.reads.as_slice() else {
                return None;
            };
            let count = hub.reads.len();
            (count > from && last.at - before.at >= BACKUP).then_some(count)
        })
        .await
    }

    async fn read_after(&self, count: usize, reason: &str) -> Result<()> {
        self.until(PROMPT, reason, |hub| {
            (hub.reads.len() > count).then_some(())
        })
        .await
    }

    async fn answered(&self, id: &str) -> Result<()> {
        self.until(Duration::from_secs(10), "voice answer", |hub| {
            hub.answers().contains(&id).then_some(())
        })
        .await
    }

    fn ask(&self, id: &str) {
        self.hub().question = Some(id.to_owned());
    }

    fn notice(&self, data: &Value) {
        let mut hub = self.hub();
        hub.seq += 1;
        let frame = format!("id: {}\nevent: runner\ndata: {data}\n\n", hub.seq);
        hub.line.as_ref().unwrap().send(frame.into()).unwrap();
    }

    fn hint(&self, field: &str, attempt: &str, call: &str) {
        let mut data = json!({"kind":"voice_inputs","bots":[],"call_id":call});
        data[field] = json!(attempt);
        self.notice(&data);
    }

    async fn exit(&mut self) -> Result<Hub> {
        let status = timeout(PATIENT, self.child.wait()).await??;
        ensure!(status.success(), "unexpected runner exit");
        Ok(std::mem::take(&mut *self.hub()))
    }

    async fn close(mut self) -> Result<Hub> {
        self.hub().closed = true;
        let hub = self.exit().await?;
        let complete = hub.complete.as_ref().context("missing completion")?;
        assert_eq!(complete["outcome"], "completed");
        assert_eq!(complete["text"], "");
        assert_eq!(hub.started, 1);
        Ok(hub)
    }
}

async fn hints_then_drop_then_reconnect(runtime: &str) -> Result<()> {
    let call = Call::start(runtime, Hub::default()).await?;

    // A hint for another attempt or call leaves the backup deadline alone.
    let count = call.backed_off().await?;
    call.ask("first");
    call.hint("attempt_id", "other", "session");
    call.hint("attempt_id", "demo", "different");
    sleep(PROMPT).await;
    assert_eq!(call.hub().reads.len(), count);
    call.hint("attempt_id", "demo", "session");
    call.read_after(count, "hinted read").await?;
    call.answered("first").await?;

    // Losing the stream ends the backup wait. Polling then finds a question
    // which no hint announced.
    let count = call.backed_off().await?;
    let cursor = {
        let mut hub = call.hub();
        hub.down = true;
        hub.line = None;
        hub.seq
    };
    call.read_after(count, "read after the drop").await?;
    let count = call.hub().reads.len();
    call.until(Duration::from_secs(4), "fast polls", |hub| {
        (hub.reads.len() >= count + 3).then_some(())
    })
    .await?;
    call.ask("second");
    call.answered("second").await?;

    // The stream resumes from its cursor and restores the backup interval.
    call.hub().down = false;
    let opened = call
        .until(PATIENT, "reconnect", |hub| {
            (hub.opened.len() == 2).then(|| hub.opened.clone())
        })
        .await?;
    assert_eq!(opened, [None, Some(cursor)]);
    let count = call.backed_off().await?;
    call.ask("third");
    call.hint("attempt_id", "demo", "session");
    call.read_after(count, "hint after the reconnect").await?;
    call.answered("third").await?;

    let hub = call.close().await?;
    assert_eq!(hub.answers(), ["first", "second", "third"]);
    assert_eq!(hub.reads[0].phase, "voice=busy");
    let keys: HashSet<_> = hub.reads.iter().map(|read| &read.key).collect();
    assert_eq!(keys.len(), hub.reads.len());
    Ok(())
}

#[tokio::test]
async fn codex_call_polls_through_a_drop_and_backs_off_after_reconnect() -> Result<()> {
    hints_then_drop_then_reconnect("codex").await
}

#[tokio::test]
async fn claude_call_polls_through_a_drop_and_backs_off_after_reconnect() -> Result<()> {
    hints_then_drop_then_reconnect("claude").await
}

#[tokio::test]
async fn a_hub_that_refuses_voice_hints_keeps_the_fast_poll() -> Result<()> {
    let call = Call::start(
        "codex",
        Hub {
            refuse_hints: true,
            ..Default::default()
        },
    )
    .await?;
    let count = call
        .until(PATIENT, "ready read on a live stream", |hub| {
            let ready = hub.reads.iter().any(|read| read.phase == "voice=ready");
            (ready && hub.line.is_some()).then_some(hub.reads.len())
        })
        .await?;
    call.until(Duration::from_secs(5), "fast polls", |hub| {
        (hub.reads.len() >= count + 4).then_some(())
    })
    .await?;
    call.ask("unhinted");
    call.answered("unhinted").await?;
    assert_eq!(call.close().await?.answers(), ["unhinted"]);
    Ok(())
}

#[tokio::test]
async fn one_failed_read_is_repeated_with_its_key_and_a_second_ends_the_call() -> Result<()> {
    let mut call = Call::start("codex", Hub::default()).await?;
    let count = call.backed_off().await?;
    {
        // A restarting hub drops the stream and refuses the read it causes.
        let mut hub = call.hub();
        hub.question = Some("kept".to_owned());
        hub.faults = 1;
        hub.down = true;
        hub.line = None;
    }
    call.answered("kept").await?;
    {
        let hub = call.hub();
        let [failed, again] = &hub.reads[count..count + 2] else {
            unreachable!()
        };
        assert_eq!(failed.key, again.key);
        assert_eq!(failed.phase, again.phase);
        assert!(again.at - failed.at >= Duration::from_secs(1));
    }

    call.hub().faults = 2;
    let hub = call.exit().await?;
    assert_eq!(hub.complete.as_ref().unwrap()["outcome"], "failed");
    assert_eq!(hub.faults, 0);
    let [.., failed, last] = hub.reads.as_slice() else {
        unreachable!()
    };
    assert_eq!(failed.key, last.key);
    assert_eq!(hub.answers(), ["kept"]);
    Ok(())
}

/// Needs the notice hook in docs/voice_hints.md.
#[tokio::test]
async fn an_older_hub_can_name_the_attempt_run_id() -> Result<()> {
    let call = Call::start("codex", Hub::default()).await?;
    let count = call.backed_off().await?;
    call.ask("older");
    call.hint("run_id", "demo", "session");
    call.read_after(count, "older hint").await?;
    call.answered("older").await?;
    call.close().await?;
    Ok(())
}

/// Needs the supervisor hook in docs/voice_hints.md.
#[tokio::test]
async fn a_slow_heartbeat_delays_neither_a_hint_nor_the_drop() -> Result<()> {
    let call = Call::start("codex", Hub::default()).await?;
    call.backed_off().await?;
    call.hub().hold_heartbeat = true;
    call.notice(&json!({"kind":"performance"}));
    let holding = |hub: &Hub| hub.holding.then_some(hub.reads.len());
    let count = call.until(PATIENT, "held heartbeat", holding).await?;
    call.ask("prompt");
    call.hint("attempt_id", "demo", "session");
    call.read_after(count, "hint during a heartbeat").await?;
    call.answered("prompt").await?;

    let count = call.hub().reads.len();
    {
        let mut hub = call.hub();
        hub.down = true;
        hub.line = None;
    }
    call.read_after(count, "drop during a heartbeat").await?;
    call.hub().hold_heartbeat = false;
    call.close().await?;
    Ok(())
}
