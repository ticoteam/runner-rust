use super::Integrations;
use crate::hub::segment;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const MAX: u64 = 25 * 1024 * 1024;

#[derive(Default, Debug, Serialize)]
pub struct PublishSummary {
    pub synced: usize,
    pub known: usize,
    pub refused: usize,
    pub pending: usize,
    pub failed: usize,
}

#[derive(Serialize, Deserialize)]
struct Record {
    digest: String,
    modified: f64,
    tries: u8,
    synced: bool,
}

type Ledger = BTreeMap<String, Record>;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn safe_join(root: &Path, name: &Path) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for part in name.components() {
        let Component::Normal(s) = part else {
            anyhow::bail!("expected relative path")
        };
        let s = s.to_str().unwrap_or_default();
        ensure!(
            !s.starts_with('.') && !s.is_empty() && !s.contains(['\\', '\n', '\r']),
            "unsafe path"
        );
        path.push(s);
        ensure!(!path.is_symlink(), "link excluded");
    }
    Ok(path)
}

fn inspect(root: &Path, rel: &str) -> Result<(Vec<u8>, f64)> {
    let path = safe_join(root, Path::new(rel))?;
    let file = fs::symlink_metadata(&path)?;
    ensure!(file.is_file() && file.len() <= MAX, "not publishable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            file.nlink() == 1 && file.mode() & 0o111 == 0,
            "executable or linked file"
        );
    }
    let name = rel.to_ascii_lowercase();
    ensure!(
        ![
            "secret",
            "token",
            "password",
            "credential",
            "private_key",
            "id_rsa",
            ".env"
        ]
        .iter()
        .any(|s| name.contains(s)),
        "private-looking name"
    );
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .unwrap_or_default();
    ensure!(
        matches!(
            ext,
            "md" | "txt"
                | "csv"
                | "json"
                | "tsv"
                | "pdf"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "html"
                | "xlsx"
                | "pptx"
                | "docx"
        ),
        "unsupported report type"
    );
    let mut bytes = vec![];
    fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX
            && !bytes.starts_with(b"#!")
            && !bytes.starts_with(b"MZ")
            && !bytes.starts_with(b"\x7fELF")
            && !matches!(
                bytes.get(..4),
                Some(
                    [0xfe, 0xed, 0xfa, _]
                        | [_, 0xfa, 0xed, 0xfe]
                        | [0xca, 0xfe, 0xba, _]
                        | [_, 0xba, 0xfe, 0xca]
                )
            ),
        "program excluded"
    );
    let when = file
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Ok((bytes, when.as_secs_f64()))
}

fn collect(root: &Path, folders: Vec<String>, ledger: &mut Ledger) -> Result<(Vec<String>, usize)> {
    let mut dirs = vec![];
    for folder in folders {
        let rel = Path::new(&folder);
        ensure!(!rel.as_os_str().is_empty(), "empty publish folder");
        let path = safe_join(root, rel)?;
        if path.is_dir() {
            dirs.push(path);
        }
    }
    let mut found = vec![];
    let mut skipped = 0;
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            if found.len() >= 2000 {
                break;
            }
            let item = item?;
            let path = item.path();
            let rel = path.strip_prefix(root)?;
            if item.file_type()?.is_dir() {
                if rel.components().count() <= 6 && safe_join(root, rel).is_ok() {
                    dirs.push(path);
                }
                continue;
            }
            let Some(rel) = rel.to_str() else {
                skipped += 1;
                continue;
            };
            let Ok((data, modified)) = inspect(root, rel) else {
                skipped += 1;
                continue;
            };
            let digest = digest(&data);
            if !ledger
                .get(rel)
                .is_some_and(|record| record.digest == digest)
            {
                ledger.insert(
                    rel.to_owned(),
                    Record {
                        digest,
                        modified,
                        tries: 0,
                        synced: false,
                    },
                );
            }
            found.push(rel.to_owned());
        }
    }
    found.sort_unstable();
    found.dedup();
    Ok((found, skipped))
}

fn save(path: &Path, ledger: &Ledger) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(&serde_json::to_vec(ledger)?)?;
    temp.as_file().sync_data()?;
    temp.persist(path)?;
    Ok(())
}

impl Integrations {
    pub async fn publish(&self, bot: &str, checkout: &Path) -> Result<PublishSummary> {
        self.publish_turn(bot, "synthetic", checkout, &Value::Null)
            .await
    }

    pub async fn publish_turn(
        &self,
        bot: &str,
        attempt: &str,
        checkout: &Path,
        config: &Value,
    ) -> Result<PublishSummary> {
        segment(bot)?;
        segment(attempt)?;
        let checkout = checkout.canonicalize()?;
        ensure!(
            checkout.starts_with(&self.0.root) && checkout != self.0.root,
            "expected child checkout"
        );
        let _lock = self.0.publishing.lock().await;
        let directory = self.0.root.join("file-outbox");
        ensure!(!directory.is_symlink(), "unexpected outbox link");
        fs::create_dir_all(&directory)?;
        let state = directory.join(format!("{bot}.json"));
        ensure!(!state.is_symlink(), "unexpected ledger link");
        let mut ledger: Ledger = if state.try_exists()? {
            serde_json::from_slice(&fs::read(&state)?)?
        } else {
            Ledger::default()
        };
        let folders = match config["files"]["publish"].as_array() {
            Some(items) => items
                .iter()
                .map(|s| s.as_str().unwrap_or_default().to_owned())
                .collect(),
            None => vec!["reports".into(), "artifacts".into()],
        };
        let base = checkout.clone();
        let (found, refused, mut ledger) = tokio::task::spawn_blocking(move || {
            let (found, refused) = collect(&base, folders, &mut ledger)?;
            Ok::<_, anyhow::Error>((found, refused, ledger))
        })
        .await??;
        save(&state, &ledger)?;
        let mut summary = PublishSummary {
            refused,
            ..Default::default()
        };
        let undated: Vec<_> = found
            .iter()
            .filter(|p| !ledger[*p].synced && ledger[*p].tries < 20)
            .collect();
        for batch in undated.chunks(500) {
            let files: Vec<_> = batch
                .iter()
                .map(|p| {
                    let record = &ledger[*p];
                    json!({"path":p,"digest":record.digest,"modified":record.modified})
                })
                .collect();
            let body = json!({"bot":bot,"attempt":attempt,"files":files});
            let key = format!(
                "file-dates:{bot}:{}",
                &digest(&serde_json::to_vec(&body)?)[..32]
            );
            let Ok(answer) = self.0.hub.post("files/dates", &body, &key).await else {
                break;
            };
            for name in answer["known"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if batch.iter().any(|p| p.as_str() == name) {
                    ledger.get_mut(name).unwrap().synced = true;
                }
            }
        }
        let mut sent = 0;
        for rel in &found {
            let record = ledger.get_mut(rel).unwrap();
            if record.synced {
                summary.known += 1;
                continue;
            }
            if record.tries >= 20 {
                summary.failed += 1;
                continue;
            }
            if sent >= 40 {
                summary.pending += 1;
                continue;
            }
            let Ok((data, _)) = inspect(&checkout, rel) else {
                summary.refused += 1;
                continue;
            };
            if digest(&data) != record.digest {
                summary.pending += 1;
                continue;
            }
            let key = format!(
                "file:{bot}:{}:{}:t",
                &digest(rel.as_bytes())[..16],
                &record.digest[..32]
            );
            let modified = format!("{:.3}", record.modified);
            let name = rel.rsplit('/').next().unwrap();
            let fields = [
                ("bot", bot),
                ("attempt", attempt),
                ("path", rel.as_str()),
                ("name", name),
                ("modified", modified.as_str()),
            ];
            let request = || {
                self.0
                    .hub
                    .request("files/uploads", Some((&Value::Null, &key)))
                    .map(|r| {
                        let mut headers = reqwest::header::HeaderMap::new();
                        headers.insert(
                            reqwest::header::CONTENT_TYPE,
                            reqwest::header::HeaderValue::from_static("application/octet-stream"),
                        );
                        r.query(&fields)
                            .headers(headers)
                            .timeout(Duration::from_secs(120))
                    })
            };
            sent += 1;
            match request()?.body(data).send().await {
                Ok(r) if r.status().is_success() => {
                    record.synced = true;
                    summary.synced += 1;
                }
                response => {
                    record.tries += 1;
                    let permanent =
                        response.is_ok_and(|r| !r.status().is_server_error() && r.status() != 429);
                    if permanent || record.tries >= 20 {
                        record.tries = 20;
                        summary.failed += 1;
                        let _ = self
                            .0
                            .hub
                            .request(
                                "files/uploads",
                                Some((&Value::Null, &format!("{key}:not-synced"))),
                            )?
                            .query(&fields)
                            .query(&[("sync", "failed")])
                            .body(Vec::new())
                            .send()
                            .await;
                    } else {
                        summary.pending += 1;
                    }
                }
            }
            save(&state, &ledger)?;
        }
        save(&state, &ledger)?;
        Ok(summary)
    }
}
