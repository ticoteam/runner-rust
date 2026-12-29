//! Session backups use three trees. The original index and the user's
//! stash stack remain available throughout, including failed captures.
use super::{Tree, git, inside, revision};
use crate::jobs::process::ScratchIndex;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, path::Path};

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Snapshot {
    pub head: String,
    pub index: String,
    working: String,
    loose: String,
}

fn executable(path: &Path) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(path.metadata()?.permissions().mode() & 0o100 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(false)
    }
}

fn inventory(root: &Path) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    let mut remaining = 10_000;
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder)? {
            ensure!(remaining > 0, "session too large to inspect");
            remaining -= 1;
            let entry = entry?;
            if folder == root && entry.file_name() == ".git" {
                ensure!(entry.file_type()?.is_file(), "invalid session metadata");
                continue;
            }
            let name = super::text(entry.path().strip_prefix(root)?)?.to_owned();
            let path = inside(root, &name)?;
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(name);
            }
        }
    }
    Ok(files)
}

// The archive intentionally excludes some build output. Removal needs a
// separate comparison of *all* files, including ignored ones and the Git link.
// Never follow a substituted root, open a pipe or read an unbounded cache.
pub(super) async fn fingerprint(root: &Path, original: &str) -> Result<[u8; 32]> {
    let root = root.to_owned();
    let original = original.to_owned();
    tokio::task::spawn_blocking(move || {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        ensure!(super::identity(&root)? == original, "session replaced");
        let mut names = inventory(&root)?;
        names.insert(".git".to_owned());
        let mut remaining = 128 * 1024 * 1024_u64;
        let mut digest = Sha256::new();
        for name in names {
            let path = root.join(&name);
            let mut options = fs::OpenOptions::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = options.read(true).open(&path)?;
            let meta = file.metadata()?;
            ensure!(
                meta.is_file() && meta.len() <= remaining,
                "session comparison limit"
            );
            digest.update(name.as_bytes());
            digest.update([0, u8::from(executable(&path)?)]);
            digest.update(meta.len().to_le_bytes());
            let copied = std::io::copy(&mut file.take(meta.len() + 1), &mut digest)?;
            ensure!(copied == meta.len(), "session file changed size");
            remaining -= copied;
        }
        Ok(digest.finalize().into())
    })
    .await?
}

// Feed Git raw bytes and explicit modes. Neither clean filters nor an index
// stat cache can hide an edit from the final comparison.
async fn disk_tree(tree: &Tree, names: &[&String]) -> Result<String> {
    let dir = &tree.dir;
    let index = ScratchIndex::new(&tree.repo.workspace)?;
    index.git(dir, &["read-tree", "--empty"]).await?;
    for batch in names.chunks(64) {
        let mut hash = vec!["hash-object", "--no-filters", "-w", "--"];
        hash.extend(batch.iter().map(|s| s.as_str()));
        let output = git(dir, &hash).await?;
        let mut blobs = output.lines();
        let mut entries = Vec::new();
        for name in batch {
            let oid = revision(blobs.next().context("missing session blob")?)?;
            let mode = if executable(&inside(dir, name)?)? {
                "100755"
            } else {
                "100644"
            };
            entries.push(format!("{mode},{oid},{name}"));
        }
        ensure!(blobs.next().is_none(), "unexpected session blob");
        let mut args = vec!["update-index", "--add"];
        for entry in &entries {
            args.extend(["--cacheinfo", entry]);
        }
        index.git(dir, &args).await?;
    }
    index.git(dir, &["write-tree"]).await
}

impl Snapshot {
    pub async fn capture(tree: &Tree) -> Result<Self> {
        let head = tree.verify().await?;
        let dir = &tree.dir;
        let mut files = inventory(dir)?;
        let ignored = tree
            .paths(&[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ])
            .await?;
        for name in ignored {
            if ["target/", "node_modules/", "build/"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            {
                files.remove(&name);
            }
        }
        let index = git(dir, &["write-tree"]).await?;
        let tracked = tree
            .paths(&["ls-tree", "-r", "--name-only", "-z", &index])
            .await?;
        let records = tree.paths(&["ls-files", "-v", "--stage", "-z"]).await?;
        ensure!(records.len() == tracked.len(), "incomplete session index");
        let mut all = files.clone();
        all.extend(tracked.iter().cloned());
        let sensitive = if all.is_empty() {
            None
        } else {
            Some(Tree::validate_files(dir, &all)?)
        };
        let staged = tree
            .paths(&[
                "diff",
                "--cached",
                "--name-only",
                "--no-renames",
                "-z",
                "HEAD",
            ])
            .await?;
        for row in records {
            let (fields, name) = row.split_once('\t').context("invalid index")?;
            let mut fields = fields.split_whitespace();
            ensure!(
                tracked.contains(name)
                    && fields.next() == Some("H")
                    && matches!(fields.next(), Some("100644" | "100755")),
                "unsupported session index"
            );
            let oid = revision(fields.next().context("missing staged object")?)?;
            if staged.contains(name) {
                let blob = git(dir, &["cat-file", "blob", oid]).await?;
                ensure!(
                    !sensitive
                        .as_ref()
                        .context("missing validator")?
                        .is_match(blob.as_bytes()),
                    "unsafe staged contents"
                );
            }
        }
        let working = disk_tree(tree, &files.intersection(&tracked).collect::<Vec<_>>()).await?;
        let loose = disk_tree(tree, &files.difference(&tracked).collect::<Vec<_>>()).await?;
        Ok(Self {
            head,
            index,
            working,
            loose,
        })
    }

    pub async fn clean(&self, tree: &Tree) -> Result<bool> {
        let original = git(&tree.dir, &["rev-parse", "HEAD^{tree}"]).await?;
        Ok(self.index == original
            && self.working == original
            && git(&tree.dir, &["ls-tree", &self.loose]).await?.is_empty())
    }

    pub async fn archive(&self, tree: &Tree) -> Result<String> {
        let dir = &tree.dir;
        let index = git(
            dir,
            &[
                "commit-tree",
                &self.index,
                "-p",
                &self.head,
                "-m",
                "Session index",
            ],
        )
        .await?;
        let loose = git(dir, &["commit-tree", &self.loose, "-m", "Session drafts"]).await?;
        git(
            dir,
            &[
                "commit-tree",
                &self.working,
                "-p",
                &self.head,
                "-p",
                &index,
                "-p",
                &loose,
                "-m",
                "Park synthetic session",
            ],
        )
        .await
    }

    pub async fn restore(&self, tree: &Tree) -> Result<()> {
        let dir = &tree.dir;
        ensure!(tree.verify().await? == self.head, "session branch moved");
        ensure!(inventory(dir)?.is_empty(), "occupied session restore path");
        let index = ScratchIndex::new(&tree.repo.workspace)?;
        for object in [&self.working, &self.loose] {
            index.git(dir, &["read-tree", revision(object)?]).await?;
            index.git(dir, &["checkout-index", "--all"]).await?;
        }
        git(dir, &["read-tree", revision(&self.index)?]).await?;
        ensure!(
            &Self::capture(tree).await? == self,
            "incomplete session restore"
        );
        Ok(())
    }
}
