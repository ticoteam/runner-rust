//! The experiment accepts only loopback HTTP and a fixed synthetic identity.
//! Never consult ambient auth, proxy, DNS, cookies or redirect destinations.
use anyhow::{Result, ensure};
use reqwest::{Client, Response, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fmt, time::Duration};
use uuid::Uuid;

#[derive(Clone)]
pub struct Hub {
    base: Url,
    client: Client,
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
        Self {
            status,
            code: error["code"].as_str().unwrap_or("protocol").into(),
            detail: error["detail"].as_str().unwrap_or_default().into(),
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
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Tico-Client/0.2.1")
            .connect_timeout(Duration::from_secs(2))
            .read_timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self { base, client })
    }

    pub(crate) fn request(
        &self,
        path: &str,
        post: Option<(&Value, &str)>,
    ) -> Result<reqwest::RequestBuilder> {
        let url = self.endpoint(path)?;
        let req = match post {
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
    async fn send(&self, path: &str, post: Option<(&Value, &str)>) -> Result<Value> {
        Self::response(self.request(path, post)?).await
    }
    pub(crate) async fn response(request: reqwest::RequestBuilder) -> Result<Value> {
        let req = request.timeout(Duration::from_secs(10));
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
        let body = serde_json::from_slice(&bytes);
        if !status.is_success() {
            return Err(Refusal::parse(status.as_u16(), body.unwrap_or(Value::Null)).into());
        }
        Ok(body?)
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

#[cfg(test)]
mod tests {
    use super::*;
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
