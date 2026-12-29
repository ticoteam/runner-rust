use super::Integrations;
use crate::hub::segment;
use crate::jobs::Checkout;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX: u64 = 25 * 1024 * 1024;
const RETRIES: u8 = 20;
const DRAIN: usize = 20;
const PER_TURN: usize = 40;
const PAGE: &str = ".tico-make-page-attempt";

#[derive(Default, Debug, Serialize)]
pub struct PublishSummary {
    pub synced: usize,
    pub known: usize,
    pub refused: usize,
    pub pending: usize,
    pub failed: usize,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    digest: String,
    #[serde(default)]
    modified: Option<f64>,
    tries: u8,
    synced: bool,
}

#[derive(Serialize, Deserialize)]
struct Delivery {
    checkout: PathBuf,
    attempt: String,
    path: String,
    record: Record,
    created: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    history: BTreeMap<String, Record>,
    pending: Vec<Delivery>,
    refused: BTreeSet<String>,
}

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

fn page_checkout(root: &Path) -> bool {
    !matches!(root.join(PAGE).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn folders(root: &Path, config: &Value) -> Vec<String> {
    let mut list = config["files"]["publish"].as_array();
    let manifest;
    if list.is_none()
        && let Ok(meta) = crate::manifest::manifest_path(root).symlink_metadata()
        && meta.is_file()
        && let Ok(value) = crate::manifest::read(root)
    {
        manifest = value;
        list = manifest["files"]["publish"].as_array();
    }
    match list {
        Some(items) => items
            .iter()
            .map(|s| s.as_str().unwrap_or_default().trim().to_owned())
            .collect(),
        None => vec!["reports".into(), "artifacts".into()],
    }
}

fn candidates(root: &Path, folders: Vec<String>, ledger: &Ledger) -> Result<Vec<String>> {
    let mut dirs = vec![];
    for folder in folders {
        ensure!(!folder.is_empty(), "empty publish folder");
        let path = safe_join(root, Path::new(&folder))?;
        if path.is_dir() {
            dirs.push((path, 0));
        }
    }
    let mut paths = BTreeSet::new();
    while let Some((dir, depth)) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let path = item.path();
            let rel = path.strip_prefix(root)?;
            if item.file_type()?.is_dir() {
                if depth < 6 && safe_join(root, rel).is_ok() {
                    dirs.push((path, depth + 1));
                }
                continue;
            }
            let Some(rel) = rel.to_str() else { continue };
            if item.file_name() == ".DS_Store" {
                continue;
            }
            let seen = ledger.refused.contains(rel) || ledger.history.contains_key(rel);
            let time = path.symlink_metadata().and_then(|m| m.modified()).ok();
            paths.insert((seen, std::cmp::Reverse(time), rel.to_owned()));
        }
    }
    let fresh = paths.iter().take_while(|p| !p.0).count();
    Ok(paths
        .into_iter()
        .take(fresh.min(2000) + 5 * PER_TURN)
        .map(|(_, _, path)| path)
        .collect())
}

fn scan(
    root: &Path,
    folders: Vec<String>,
    ledger: &mut Ledger,
    summary: &mut PublishSummary,
) -> Result<Vec<(String, Record)>> {
    let mut found = vec![];
    for path in candidates(root, folders, ledger)? {
        let Ok((bytes, modified)) = inspect(root, &path) else {
            ledger.refused.insert(path);
            summary.refused += 1;
            continue;
        };
        ledger.refused.remove(&path);
        let hash = digest(&bytes);
        if ledger
            .pending
            .iter()
            .any(|row| row.path == path && row.record.digest == hash)
        {
            continue;
        }
        let mut tries = 0;
        if let Some(old) = ledger.history.get(&path).filter(|r| r.digest == hash) {
            if old.synced && old.modified.is_some() {
                summary.known += 1;
                continue;
            }
            if old.tries >= RETRIES {
                summary.failed += 1;
                continue;
            }
            tries = old.tries;
        }
        found.push((
            path,
            Record {
                digest: hash,
                modified: Some(modified),
                tries,
                synced: false,
            },
        ));
    }
    Ok(found)
}

// A turn owns the checkout locks. Plain directory scans never invoke Git.
async fn committed_times(checkout: &Checkout, found: &mut [(String, Record)]) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let index = checkout.publication_git(&["ls-files", "-z"]).await?;
    let dirty = checkout
        .publication_git(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-only",
            "-z",
            "HEAD",
            "--",
        ])
        .await?;
    let mut clean: BTreeSet<_> = index.split('\0').collect();
    for path in dirty.split('\0') {
        clean.remove(path);
    }
    for (path, file) in found {
        if clean.contains(path.as_str())
            && let Ok(value) = checkout
                .publication_git(&[
                    "--literal-pathspecs",
                    "log",
                    "-1",
                    "--format=%ct",
                    "HEAD",
                    "--",
                    path,
                ])
                .await
            && let Ok(seconds) = value.parse::<u64>()
        {
            file.modified = Some(seconds as f64);
        }
    }
    Ok(())
}

fn load(path: &Path) -> Result<Ledger> {
    ensure!(!path.is_symlink(), "unexpected ledger link");
    if !path.try_exists()? {
        return Ok(Ledger::default());
    }
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= 20_000_000, "invalid ledger");
    let bytes = fs::read(path)?;
    if let Ok(ledger) = serde_json::from_slice(&bytes) {
        return Ok(ledger);
    }
    // Earlier ledgers had no checkout or attempt. Rebind retries only
    // when the same bot scans the same path and digest again.
    Ok(Ledger {
        history: serde_json::from_slice(&bytes)?,
        ..Ledger::default()
    })
}

fn save(path: &Path, ledger: &Ledger) -> Result<()> {
    let parent = path.parent().unwrap();
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&serde_json::to_vec(ledger)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

fn ledgers(root: &Path) -> Result<Vec<(String, PathBuf, Ledger)>> {
    let dir = root.join("file-outbox");
    ensure!(!dir.is_symlink(), "unexpected outbox link");
    let mut entries = vec![];
    if dir.try_exists()? {
        for item in fs::read_dir(dir)? {
            let path = item?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let bot = segment(
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default(),
                )?;
                let ledger = load(&path)?;
                entries.push((bot.to_owned(), path, ledger));
            }
        }
    }
    entries.sort_by_key(|(_, _, ledger)| ledger.pending.first().map(|row| row.created));
    Ok(entries)
}

fn legacy_hold(checkout: &Path, path: &str, record: &Record) -> Result<bool> {
    if record.synced || record.tries >= RETRIES {
        return Ok(false);
    }
    // A pre-queue retry has no saved checkout identity. Protect only
    // copies that can still supply the original digest, or unreadable ones.
    if !safe_join(checkout, Path::new(path))?.try_exists()? {
        return Ok(false);
    }
    let (bytes, _) = inspect(checkout, path)?;
    Ok(digest(&bytes) == record.digest)
}

impl Integrations {
    pub fn pending_under(root: &Path, checkout: &Path) -> bool {
        let Ok(entries) = ledgers(root) else {
            return true;
        };
        entries.iter().any(|(_, _, ledger)| {
            ledger
                .pending
                .iter()
                .any(|row| root.join(&row.checkout) == checkout)
                || ledger
                    .history
                    .iter()
                    .any(|(path, record)| legacy_hold(checkout, path, record).unwrap_or(true))
        })
    }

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
        self.publish_in(bot, attempt, checkout, config, None).await
    }

    pub(crate) async fn publish_completed(
        &self,
        attempt: &Value,
        folder: &Path,
        config: &Value,
        checkout: Option<&Checkout>,
    ) {
        if !attempt["make_page"]["task"].is_object()
            && let (Some(bot), Some(id)) = (attempt["bot"].as_str(), attempt["id"].as_str())
            && self
                .publish_in(bot, id, folder, config, checkout)
                .await
                .is_err()
        {
            eprintln!("Could not publish synthetic reports. The turn result is unchanged.");
        }
    }

    async fn publish_in(
        &self,
        bot: &str,
        attempt: &str,
        checkout: &Path,
        config: &Value,
        placement: Option<&Checkout>,
    ) -> Result<PublishSummary> {
        segment(bot)?;
        segment(attempt)?;
        let checkout = checkout.canonicalize()?;
        let relative = checkout.strip_prefix(&self.0.root)?;
        ensure!(
            !relative.as_os_str().is_empty()
                && safe_join(&self.0.root, relative)? == checkout
                && placement.is_none_or(|p| p.directory == checkout),
            "expected child checkout"
        );
        if page_checkout(&checkout) {
            return Ok(PublishSummary::default());
        }
        let _lock = self.0.publishing.lock().await;
        let directory = self.0.root.join("file-outbox");
        ensure!(!directory.is_symlink(), "unexpected outbox link");
        fs::create_dir_all(&directory)?;
        let state = directory.join(format!("{bot}.json"));
        let mut ledger = load(&state)?;
        let base = checkout.clone();
        let config = config.clone();
        let (mut found, mut summary, mut ledger) = tokio::task::spawn_blocking(move || {
            let mut summary = PublishSummary::default();
            let found = scan(&base, folders(&base, &config), &mut ledger, &mut summary)?;
            Ok::<_, anyhow::Error>((found, summary, ledger))
        })
        .await??;
        if let Some(placement) = placement {
            let _ = committed_times(placement, &mut found).await;
        }
        let known = self.dates(bot, attempt, &found).await?;
        let mut queued = 0;
        for (path, mut record) in found {
            if known.contains(&path) {
                record.synced = true;
                ledger.history.insert(path, record);
                summary.known += 1;
            } else if queued < PER_TURN {
                ledger.history.remove(&path);
                ledger.pending.push(Delivery {
                    checkout: relative.to_owned(),
                    attempt: attempt.to_owned(),
                    path,
                    record,
                    created: SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
                });
                queued += 1;
            } else {
                summary.pending += 1;
            }
        }
        save(&state, &ledger)?;
        self.drain_files(bot, &state, &mut ledger, DRAIN, &mut summary)
            .await?;
        Ok(summary)
    }

    async fn dates(
        &self,
        bot: &str,
        attempt: &str,
        found: &[(String, Record)],
    ) -> Result<BTreeSet<String>> {
        let mut known = BTreeSet::new();
        for batch in found.chunks(500) {
            let files: Vec<_> = batch
                .iter()
                .map(|(path, file)| {
                    let modified = file.modified.filter(|time| *time > 0.0);
                    json!({"path":path,"digest":file.digest,"modified":modified})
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
                if batch.iter().any(|(path, _)| path == name) {
                    known.insert(name.to_owned());
                }
            }
        }
        Ok(known)
    }

    pub async fn retry_files(&self) -> Result<PublishSummary> {
        let mut summary = PublishSummary::default();
        let Ok(_guard) = self.0.publishing.try_lock() else {
            return Ok(summary);
        };
        let mut budget = DRAIN;
        for (bot, state, mut ledger) in ledgers(&self.0.root)? {
            let limit = budget.min(ledger.pending.len());
            self.drain_files(&bot, &state, &mut ledger, limit, &mut summary)
                .await?;
            budget -= limit;
        }
        Ok(summary)
    }

    async fn drain_files(
        &self,
        bot: &str,
        state: &Path,
        ledger: &mut Ledger,
        limit: usize,
        summary: &mut PublishSummary,
    ) -> Result<()> {
        let mut cursor = 0;
        for _ in 0..limit.min(ledger.pending.len()) {
            let row = &mut ledger.pending[cursor];
            let base = self.0.root.clone();
            let checkout = row.checkout.clone();
            let path = row.path.clone();
            let expected = row.record.digest.clone();
            let inspected = tokio::task::spawn_blocking(move || {
                let root = safe_join(&base, &checkout)?;
                ensure!(root != base && !page_checkout(&root), "invalid checkout");
                let (data, _) = inspect(&root, &path)?;
                Ok::<_, anyhow::Error>((digest(&data) == expected).then_some(data))
            })
            .await?;
            let data = match inspected {
                Ok(Some(bytes)) => bytes,
                other => {
                    // A stale entry no longer holds a checkout. A future scan
                    // can submit the replacement with its own digest and date.
                    if other.is_err() {
                        summary.refused += 1;
                    }
                    ledger.pending.remove(cursor);
                    save(state, ledger)?;
                    continue;
                }
            };
            let key = format!(
                "file:{bot}:{}:{}:t",
                &digest(row.path.as_bytes())[..16],
                &row.record.digest[..32]
            );
            let response = self.upload(bot, row, &key, data, false).await?;
            match response {
                Ok(r) if r.status().is_success() => {
                    row.record.synced = true;
                    summary.synced += 1;
                }
                response => {
                    row.record.tries = row.record.tries.saturating_add(1);
                    let permanent =
                        response.is_ok_and(|r| !r.status().is_server_error() && r.status() != 429);
                    if !permanent && row.record.tries < RETRIES {
                        cursor += 1;
                        save(state, ledger)?;
                        continue;
                    }
                    row.record.tries = RETRIES;
                    summary.failed += 1;
                }
            }
            let done = ledger.pending.remove(cursor);
            ledger
                .history
                .insert(done.path.clone(), done.record.clone());
            save(state, ledger)?;
            if !done.record.synced {
                let _ = self
                    .upload(bot, &done, &format!("{key}:not-synced"), vec![], true)
                    .await;
            }
        }
        summary.pending += ledger.pending.len();
        Ok(())
    }

    async fn upload(
        &self,
        bot: &str,
        row: &Delivery,
        key: &str,
        data: Vec<u8>,
        failed: bool,
    ) -> Result<reqwest::Result<reqwest::Response>> {
        let modified = format!("{:.3}", row.record.modified.unwrap_or_default());
        let mut fields = vec![
            ("bot", bot),
            ("attempt", segment(&row.attempt)?),
            ("path", row.path.as_str()),
            ("name", row.path.rsplit('/').next().unwrap()),
        ];
        if row.record.modified.is_some_and(|time| time > 0.0) {
            fields.push(("modified", &modified));
        }
        if failed {
            fields.push(("sync", "failed"));
        }
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/octet-stream"),
        );
        Ok(self
            .0
            .hub
            .request("files/uploads", Some((&Value::Null, key)))?
            .query(&fields)
            .headers(headers)
            .timeout(Duration::from_secs(120))
            .body(data)
            .send()
            .await)
    }
}
