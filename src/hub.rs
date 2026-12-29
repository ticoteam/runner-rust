//! The experiment accepts only loopback HTTP and a fixed synthetic identity.
//! Never consult ambient auth, proxy, DNS, cookies or redirect destinations.
use crate::delivery::Row;
use anyhow::{Result, ensure};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{fmt, time::Duration};
use uuid::Uuid;

#[derive(Clone)]
pub struct Hub {
    base: Url,
    client: Client,
    events_client: Client,
}

#[derive(Debug)]
pub struct Refusal {
    pub status: u16,
    pub code: String,
    pub detail: String,
    pub fields: Value,
}
impl Refusal {
    pub fn parse(status: u16, body: Value) -> Self {
        let error = body.get("error").unwrap_or(&body);
        let default_code = if status == 0 {
            "unavailable"
        } else {
            "protocol"
        };
        let detail = error["detail"]
            .as_str()
            .or_else(|| error.as_str())
            .unwrap_or_default()
            .into();
        Self {
            status,
            code: error["code"].as_str().unwrap_or(default_code).into(),
            detail,
            fields: error.clone(),
        }
    }
    pub fn retry(&self) -> bool {
        self.status == 429 || self.status >= 500 || self.status == 0
    }
    pub fn lost(&self) -> bool {
        matches!(
            self.code.as_str(),
            "stale_lease" | "lease_lost" | "attempt_closed"
        ) || matches!(self.status, 401 | 403 | 410)
    }
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "synthetic hub refused request ({})", self.status)
    }
}
impl std::error::Error for Refusal {}

pub fn segment(s: &str) -> Result<&str> {
    ensure!(
        !s.is_empty()
            && s.len() <= 160
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            && !matches!(s, "." | ".."),
        "invalid identifier"
    );
    Ok(s)
}

impl Hub {
    pub fn new(origin: &str) -> Result<Self> {
        let mut base = Url::parse(origin)?;
        ensure!(
            base.scheme() == "http"
                && matches!(base.host_str(), Some("127.0.0.1" | "[::1]"))
                && base.port().is_some_and(|n| n >= 1024)
                && base.path() == "/"
                && base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "expected a loopback HTTP test hub with an explicit unprivileged port"
        );
        base.set_path("/api/v2/");
        // Event streams can be silent for a full keepalive interval. Keep
        // their socket budget independent from ordinary requests and relays.
        let client = |read_seconds| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("Tico-Client/0.2.1")
                .connect_timeout(Duration::from_secs(2))
                .read_timeout(Duration::from_secs(read_seconds))
                .build()
        };
        Ok(Self {
            base,
            client: client(10)?,
            events_client: client(90)?,
        })
    }

    pub(crate) fn request(
        &self,
        path: &str,
        post: Option<(&Value, &str)>,
    ) -> Result<reqwest::RequestBuilder> {
        let url = self.endpoint(path)?;
        let req = match post {
            None if matches!(path, "runners/me/events" | "runner-browser-commands") => {
                self.events_client.get(url)
            }
            None => self.client.get(url),
            Some((body, key)) => self
                .client
                .post(url)
                .json(body)
                .header("Idempotency-Key", key),
        };
        let req = if matches!(path, "runners/desired" | "runners/me/events") {
            req.query(&[(
                "kind",
                if cfg!(target_os = "macos") {
                    "mac"
                } else {
                    "linux"
                },
            )])
        } else {
            req
        };
        Ok(req.bearer_auth("synthetic-runner").header(
            "Accept",
            if path == "runners/me/events" {
                "text/event-stream"
            } else {
                "application/json"
            },
        ))
    }
    pub async fn events(&self, after: Option<&str>) -> Result<Response> {
        let mut req = self.request("runners/me/events", None)?;
        if let Some(cursor) = after {
            req = req
                .query(&[("after", cursor)])
                .header("Last-Event-ID", cursor);
        }
        Ok(req.send().await?.error_for_status()?)
    }
    pub async fn get(&self, path: &str) -> Result<Value> {
        self.send(path, None).await
    }
    fn endpoint(&self, path: &str) -> Result<reqwest::Url> {
        for part in path.split('/') {
            segment(part)?;
        }
        Ok(self.base.join(path)?)
    }

    pub async fn patch(&self, path: &str, body: &Value) -> Result<Value> {
        let request = self
            .client
            .patch(self.endpoint(path)?)
            .bearer_auth("synthetic-runner")
            .header("Accept", "application/json")
            .json(body);
        Self::response(request).await
    }
    pub(crate) async fn subscription_activation(&self, runtime: &str) -> Result<Value> {
        let request = self
            .request("credential-runtime", None)?
            .query(&[("subscription_runtime", segment(runtime)?)]);
        Self::response(request).await
    }
    pub async fn post(&self, path: &str, body: &Value, key: &str) -> Result<Value> {
        let identity = if key.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            key.to_owned()
        };
        self.send(path, Some((body, &identity))).await
    }
    /// Encode a batch straight from its rows. This is the busiest request, so
    /// avoid copying every payload into an intermediate JSON tree.
    pub(crate) async fn publish(&self, attempt: &str, events: &[Row], key: &str) -> Result<Ack> {
        let path = format!("attempts/{}/events", segment(attempt)?);
        let request = self
            .client
            .post(self.endpoint(&path)?)
            .bearer_auth("synthetic-runner")
            .header("Accept", "application/json")
            .header("Idempotency-Key", key)
            .json(&Batch { events });
        Self::bounded_response(request, Duration::from_secs(10)).await
    }
    async fn send(&self, path: &str, post: Option<(&Value, &str)>) -> Result<Value> {
        Self::response(self.request(path, post)?).await
    }
    pub(crate) async fn response(request: reqwest::RequestBuilder) -> Result<Value> {
        Self::bounded_response(request, Duration::from_secs(10)).await
    }

    pub(crate) async fn browser_commands(&self) -> Result<Value> {
        let request = self
            .request("runner-browser-commands", None)?
            .query(&[("wait", 25)]);
        Self::bounded_response(request, Duration::from_secs(40)).await
    }

    pub(crate) async fn browser_file(&self, id: &str, name: &str, bytes: Vec<u8>) -> Result<()> {
        let path = format!("runner-browser-commands/{}/file", segment(id)?);
        let response = self
            .client
            .post(self.endpoint(&path)?)
            .query(&[("name", name)])
            .bearer_auth("synthetic-runner")
            .header("Idempotency-Key", format!("browser-file-{id}"))
            .header("Content-Type", "application/octet-stream")
            .timeout(Duration::from_secs(10))
            .body(bytes)
            .send()
            .await?;
        ensure!(response.status().is_success(), "browser transfer refused");
        Ok(())
    }

    async fn bounded_response<T: DeserializeOwned>(
        request: reqwest::RequestBuilder,
        timeout: Duration,
    ) -> Result<T> {
        let req = request.timeout(timeout);
        let Ok(mut response) = req.send().await else {
            return Err(Refusal::parse(0, json!({})).into());
        };
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Refusal::parse(0, json!({})))?
        {
            ensure!(
                bytes.len() + chunk.len() <= 16 * 1024 * 1024,
                "hub response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            return Err(Refusal::parse(status.as_u16(), body).into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct Heartbeat {
    pub start_places: Option<bool>,
    pub turns_at_once: Option<usize>,
    pub restart: Option<bool>,
    pub end_kept: Option<Vec<String>>,
    pub compute_jobs: Option<Vec<Listing>>,
    pub worktree_actions: Option<Vec<Value>>,
    pub burst_lease: Option<Burst>,
    pub browser_exit: Option<bool>,
    pub model_exit: Option<bool>,
    pub performance: Option<bool>,
    pub subscription_accounts: Option<bool>,
    pub subscription_usage_sources: Option<bool>,
    pub subscription_usage_attempts: Option<bool>,
    pub subscription_usage_models: Option<bool>,
    pub runtime_credential_source: Option<bool>,
    pub worktree_record_stamp: Option<bool>,
    pub worktree_actions_skipped: Option<u64>,
    pub browser_exit_bots: Option<Vec<String>>,
}
#[derive(Debug, Deserialize, serde::Serialize, Clone)]
pub struct Listing {
    pub id: String,
    pub stop: bool,
    pub assigned_at: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct Burst {
    pub confirmed_at_ms: u64,
    pub run_seconds: u64,
    pub draining: bool,
}
#[derive(Deserialize)]
pub struct Claim {
    pub attempt: Option<serde_json::Map<String, Value>>,
    pub paused: Option<String>,
    pub burst_lease: Option<Burst>,
}
#[derive(Deserialize)]
pub struct Renewal {
    pub lease_seconds: Option<f64>,
    pub stop: Option<bool>,
    pub stop_reason: Option<String>,
}
#[derive(Deserialize)]
pub struct Place {
    pub reserved: bool,
    pub stop: Option<bool>,
}
#[derive(Deserialize)]
pub struct Ack {
    pub ack_seq: u64,
}
#[derive(Deserialize)]
pub struct Signal {
    pub seq: Option<i64>,
    pub after: Option<i64>,
    pub release: Option<String>,
    pub kind: Option<String>,
    pub bots: Option<Vec<String>>,
    #[serde(alias = "run_id")]
    pub attempt_id: Option<String>,
    pub call_id: Option<String>,
}

#[derive(Serialize)]
struct Batch<'a> {
    #[serde(serialize_with = "wire_rows")]
    events: &'a [Row],
}

// Previous uploads passed through a sorted JSON object. A recovered request
// must keep that order under the original key, independently of journal order.
fn wire_rows<S: serde::Serializer>(rows: &[Row], serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct WireRow<'a> {
        kind: &'a str,
        payload: &'a Value,
        seq: u64,
    }
    serializer.collect_seq(rows.iter().map(|row| WireRow {
        kind: &row.kind,
        payload: &row.payload,
        seq: row.seq,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_preserves_the_previous_event_request_bytes() -> Result<()> {
        let rows = [
            Row {
                seq: 19,
                kind: "delta".into(),
                payload: json!({"text":"hello\n猫"}),
            },
            Row {
                seq: 20,
                kind: "tool".into(),
                payload: json!({"status":"ended","id":"call"}),
            },
        ];
        let previous = json!({"events": rows});
        assert_eq!(
            serde_json::to_string(&rows[0])?,
            r#"{"seq":19,"kind":"delta","payload":{"text":"hello\n猫"}}"#
        );
        assert_eq!(
            serde_json::to_vec(&Batch { events: &rows })?,
            serde_json::to_vec(&previous)?
        );
        Ok(())
    }
    #[test]
    fn local_only() {
        for url in [
            "https://example.invalid",
            "http://127.0.0.1:8800/other",
            "http://localhost:8800",
            "http://127.0.0.1:22",
            "http://user@127.0.0.1:8800",
        ] {
            assert!(Hub::new(url).is_err());
        }
        let hub = Hub::new("http://127.0.0.1:8888").unwrap();
        for p in ["../a", "//remote", "a/%2f", "bad?url", "a\\b"] {
            assert!(hub.request(p, None).is_err());
        }
    }
    #[tokio::test]
    async fn event_reads_survive_quiet_keepalives_but_expire_after_ninety_seconds() -> Result<()> {
        use tokio::{
            io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
            time::{advance, pause, resume, timeout},
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let request = tokio::spawn(async move { hub.events(None).await });
        let (mut peer, _) = listener.accept().await?;
        let mut request_lines = BufReader::new(&mut peer).lines();
        while request_lines
            .next_line()
            .await?
            .is_some_and(|s| !s.is_empty())
        {}
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n:\n\n\r\n").await?;
        let mut response = request.await??;
        assert_eq!(response.chunk().await?.unwrap().as_ref(), b":\n\n");
        for _ in 0..2 {
            pause();
            let pending = response.chunk();
            tokio::pin!(pending);
            tokio::select! {
                biased;
                _ = &mut pending => panic!("stream closed during a quiet interval"),
                _ = advance(Duration::from_secs(50)) => {}
            }
            resume();
            peer.write_all(b"3\r\n:\n\n\r\n").await?;
            let bytes = timeout(Duration::from_secs(2), pending).await??.unwrap();
            assert_eq!(bytes.as_ref(), b":\n\n");
        }
        pause();
        let expired = response.chunk();
        tokio::pin!(expired);
        assert!(futures_util::poll!(&mut expired).is_pending());
        advance(Duration::from_secs(89)).await;
        assert!(futures_util::poll!(&mut expired).is_pending());
        advance(Duration::from_secs(2)).await;
        assert!(expired.await.unwrap_err().is_timeout());
        Ok(())
    }

    #[test]
    fn rejects_malformed() {
        assert!(serde_json::from_value::<Claim>(json!({"attempt":false})).is_err());
        assert!(serde_json::from_value::<Ack>(json!({})).is_err());
        assert!(serde_json::from_value::<Heartbeat>(json!({"turns_at_once":-1})).is_err());
        assert!(serde_json::from_value::<Renewal>(json!({"stop":"false"})).is_err());
    }
    #[test]
    fn retained_contracts() -> Result<()> {
        let Some(root) = std::env::var_os("REFERENCE") else {
            ensure!(std::env::var_os("CI").is_none(), "missing reference");
            return Ok(());
        };
        let root = std::path::PathBuf::from(root).join("contracts/runner");
        let mut folders = vec![root.join("fixtures")];
        for dir in std::fs::read_dir(root.join("releases"))? {
            folders.push(dir?.path().join("fixtures"));
        }
        for dir in folders {
            let mut count = 0;
            for file in std::fs::read_dir(dir)? {
                let path = file?.path();
                if path.extension().is_none_or(|s| s != "json") {
                    continue;
                }
                let row: Value = serde_json::from_slice(&std::fs::read(path)?)?;
                let answer = row["answer"].clone();
                let status = row["status"].as_u64().unwrap() as u16;
                count += 1;
                if status != 200 {
                    let refusal = Refusal::parse(status, answer.clone());
                    assert_eq!(refusal.code, answer["error"]["code"]);
                    assert_eq!(refusal.detail, answer["error"]["detail"]);
                    assert_eq!(refusal.retry(), status == 429 || status >= 500);
                    continue;
                }
                match row["endpoint"].as_str().unwrap() {
                    "claim" => {
                        serde_json::from_value::<Claim>(answer)?;
                    }
                    "heartbeat" => {
                        serde_json::from_value::<Heartbeat>(answer)?;
                    }
                    "events" => {
                        serde_json::from_value::<Ack>(answer)?;
                    }
                    "renew" => {
                        serde_json::from_value::<Renewal>(answer)?;
                    }
                    "runner_events" => {
                        serde_json::from_value::<Signal>(answer)?;
                    }
                    "start_place" => {
                        serde_json::from_value::<Place>(answer)?;
                    }
                    "started" => assert_eq!(answer["started"], true),
                    "complete" => {
                        assert!(answer["attempt_id"].is_string());
                        assert!(answer["message"].is_object() || answer["message"].is_null());
                    }
                    _ => anyhow::bail!("unmapped endpoint"),
                }
            }
            ensure!(count > 0, "missing release fixtures");
        }
        Ok(())
    }
}
