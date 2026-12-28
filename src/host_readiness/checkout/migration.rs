//! Move an old bot repository from AGENT.md to AGENTS.md in one local commit.
//! A turn asks for this explicitly while it holds the checkout. Nothing in
//! the readiness report calls it.
use super::{git_command, real_directory};
use crate::{host_readiness::FILE_BYTES, services, state};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions, Permissions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;

mod steps;

pub const MIGRATION_SUBJECT: &str = "Move bot instructions to AGENTS.md";

const CURRENT: &str = "AGENTS.md";
const FORMER: &str = "AGENT.md";
const CLAUDE: &str = "CLAUDE.md";
const NOTE: &str = "state.md";
const ARCHIVE: &str = "memory/archive/state.md";
const NOTE_BYTES: u64 = 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(30);
const BEGIN: &str = "<!-- tico:standing";
const END: &str = "<!-- /tico:standing -->";

#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    /// AGENTS.md already matched and nothing needed a commit.
    Current,
    /// The new local commit. Publication is a separate call.
    Committed(String),
    /// Someone's own arrangement was left alone, for this reason.
    Kept(&'static str),
}

struct Text {
    text: String,
    mode: Option<Permissions>,
}

enum Entry {
    Missing,
    File(Text),
    Link(PathBuf),
    Other,
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Links are identified, never followed.
fn load(directory: &Path, name: &str, limit: u64) -> Result<Entry> {
    let path = directory.join(name);
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
        other => other?,
    };
    if meta.is_symlink() {
        return Ok(Entry::Link(fs::read_link(path)?));
    }
    if !meta.is_file() {
        return Ok(Entry::Other);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "{name} changed while it was read");
    #[cfg(unix)]
    ensure!(
        std::os::unix::fs::MetadataExt::nlink(&meta) == 1,
        "{name} has another hard link"
    );
    ensure!(meta.len() <= limit, "{name} is too large");
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("{name} is not readable text"))?;
    ensure!(u64::try_from(text.len())? <= limit, "{name} is too large");
    Ok(Entry::File(Text {
        text,
        mode: Some(meta.permissions()),
    }))
}

/// Replace the name itself, so a link there is never written through.
fn store(directory: &Path, name: &str, content: &Text) -> Result<()> {
    let path = directory.join(name);
    let parent = path.parent().context("missing parent folder")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".migration-")
        .tempfile_in(parent)?;
    temp.write_all(content.text.as_bytes())?;
    if let Some(mode) = &content.mode {
        temp.as_file().set_permissions(mode.clone())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn shared_mode() -> Option<Permissions> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(Permissions::from_mode(0o644))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn unmanaged(text: &str) -> String {
    match (text.find(BEGIN), text.find(END)) {
        (Some(left), Some(right)) if left < right => {
            [&text[..left], &text[right + END.len()..]].concat()
        }
        _ => text.to_owned(),
    }
}

/// One short line that only sends the reader to the old name.
fn pointer(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    matches!(
        (lines.next(), lines.next()),
        (Some(line), None) if line.len() <= 200 && line.contains(FORMER)
    )
}

/// The old file comes first and any other text in the new one follows it.
fn join(former: &str, own: &str) -> String {
    let kept = unmanaged(own);
    if kept.trim().is_empty() || pointer(&kept) {
        return former.to_owned();
    }
    let moved = unmanaged(former);
    if moved.trim().is_empty() {
        return own.to_owned();
    }
    // An interrupted move already wrote the old text into the new file.
    let repeated = [steps::retire(&moved), moved].iter().any(|text| {
        kept.strip_prefix(text.trim_end())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['\r', '\n']))
    });
    if repeated {
        own.to_owned()
    } else {
        format!("{}\n\n{}", former.trim_end(), kept.trim_start())
    }
}

/// Everything is read and decided before the first write.
#[derive(Default)]
struct Plan {
    writes: Vec<(&'static str, Text)>,
    removals: Vec<&'static str>,
    /// Names whose pending changes belong in the commit.
    scope: BTreeSet<&'static str>,
}

fn plan(directory: &Path, stateless: bool) -> Result<Result<Plan, &'static str>> {
    let mut plan = Plan::default();
    plan.scope.insert(CURRENT);
    let former = load(directory, FORMER, FILE_BYTES)?;
    let own = match load(directory, CURRENT, FILE_BYTES)? {
        Entry::Missing => None,
        Entry::File(content) => Some(content),
        Entry::Link(target) if matches!(former, Entry::File(_)) && target == Path::new(FORMER) => {
            None
        }
        Entry::Link(_) | Entry::Other => return Ok(Err("AGENTS.md is not a regular file")),
    };
    if matches!(former, Entry::Missing | Entry::File(_)) {
        plan.scope.insert(FORMER);
    }
    let present = own.as_ref().map(|content| content.text.clone());
    let (text, mode) = match (former, own) {
        (Entry::File(former), own) => {
            plan.removals.push(FORMER);
            // Claude Code reads both names and would see the text twice.
            let duplicate = match load(directory, CLAUDE, NOTE_BYTES)? {
                Entry::Link(target) => target == Path::new(FORMER),
                Entry::File(content) => pointer(&unmanaged(&content.text)),
                Entry::Missing | Entry::Other => false,
            };
            if duplicate {
                plan.removals.push(CLAUDE);
            }
            let text = match own {
                Some(own) => join(&former.text, &own.text),
                None => former.text,
            };
            (text, former.mode)
        }
        (_, Some(own)) => (own.text, own.mode),
        (Entry::Link(_), None) => return Ok(Err("AGENT.md is a link")),
        // Repair or repository preparation must supply the missing file. A
        // file with only the managed section would hide that problem.
        (_, None) => return Ok(Err("the checkout has no instruction file")),
    };
    let wanted = services::instructions(&steps::retire(&text), stateless)?;
    ensure!(
        u64::try_from(wanted.len())? <= FILE_BYTES,
        "AGENTS.md has no room for the managed section"
    );
    if present.as_ref() != Some(&wanted) {
        plan.writes.push((CURRENT, Text { text: wanted, mode }));
    }
    if let Entry::File(note) = load(directory, NOTE, NOTE_BYTES)? {
        archive(directory, note, &mut plan)?;
    }
    plan.scope.extend(plan.removals.iter().copied());
    Ok(Ok(plan))
}

fn archive(directory: &Path, note: Text, plan: &mut Plan) -> Result<()> {
    for parent in ["memory", "memory/archive"] {
        let path = directory.join(parent);
        ensure!(
            !exists(&path) || real_directory(&path),
            "{parent} is not a folder"
        );
    }
    let kept = match load(directory, ARCHIVE, NOTE_BYTES)? {
        Entry::Missing => Some(Text {
            text: note.text,
            mode: shared_mode(),
        }),
        Entry::File(old) if old.text.trim().is_empty() => Some(Text {
            text: note.text,
            mode: old.mode,
        }),
        // An interrupted move got this far.
        Entry::File(old) if old.text.ends_with(&note.text) => None,
        Entry::File(old) => Some(Text {
            text: format!("{}\n\n{}", old.text, note.text),
            mode: old.mode,
        }),
        Entry::Link(_) | Entry::Other => bail!("{ARCHIVE} is not a regular file"),
    };
    if let Some(content) = kept {
        ensure!(
            u64::try_from(content.text.len())? <= NOTE_BYTES,
            "{ARCHIVE} is too large"
        );
        plan.writes.push((ARCHIVE, content));
    }
    plan.scope.insert(ARCHIVE);
    plan.removals.push(NOTE);
    Ok(())
}

/// Puts the files back unless the commit was made. This also covers a caller
/// that stops waiting.
struct Undo<'a> {
    directory: &'a Path,
    before: Vec<(&'static str, Entry)>,
}

impl Undo<'_> {
    fn apply(&mut self, plan: &Plan) -> Result<()> {
        // Copies exist under the new names before an old name goes away.
        for (name, content) in &plan.writes {
            self.before
                .push((*name, load(self.directory, name, NOTE_BYTES)?));
            store(self.directory, name, content)?;
        }
        for name in &plan.removals {
            self.before
                .push((*name, load(self.directory, name, NOTE_BYTES)?));
            fs::remove_file(self.directory.join(name))?;
        }
        Ok(())
    }

    fn restore(&self, name: &str, entry: &Entry) -> Result<()> {
        let path = self.directory.join(name);
        match entry {
            Entry::File(content) => store(self.directory, name, content)?,
            Entry::Missing => fs::remove_file(path)?,
            #[cfg(unix)]
            Entry::Link(target) => {
                if exists(&path) {
                    fs::remove_file(&path)?;
                }
                std::os::unix::fs::symlink(target, path)?;
            }
            #[cfg(not(unix))]
            Entry::Link(_) => bail!("cannot restore a link"),
            Entry::Other => {}
        }
        Ok(())
    }
}

impl Drop for Undo<'_> {
    fn drop(&mut self) {
        for (name, entry) in self.before.iter().rev() {
            let _ = self.restore(name, entry);
        }
    }
}

struct Checkout {
    root: PathBuf,
    directory: PathBuf,
    admin: PathBuf,
}

impl Checkout {
    async fn open(root: &Path, directory: &Path) -> Result<Self> {
        let root = state::temporary(root)?;
        ensure!(real_directory(directory), "missing checkout");
        let directory = directory.canonicalize()?;
        ensure!(
            directory != root && directory.starts_with(&root),
            "checkout is outside the temporary root"
        );
        let mut checkout = Self {
            root,
            directory,
            admin: PathBuf::new(),
        };
        let found = checkout
            .git(&[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-dir",
                "--git-common-dir",
            ])
            .await?;
        let paths = found
            .lines()
            .map(|line| Path::new(line).canonicalize())
            .collect::<io::Result<Vec<_>>>()?;
        let [top, admin, common] = paths.as_slice() else {
            bail!("unexpected Git layout");
        };
        ensure!(
            *top == checkout.directory
                && admin.starts_with(&checkout.root)
                && common.starts_with(&checkout.root),
            "Git metadata is outside the temporary root"
        );
        checkout.admin = admin.clone();
        Ok(checkout)
    }

    async fn git(&self, args: &[&str]) -> Result<String> {
        let mut command = git_command(&self.directory);
        for role in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{role}_NAME"), "Runner Fixture")
                .env(format!("GIT_{role}_EMAIL"), "fixture@example.invalid");
        }
        command.arg("--literal-pathspecs");
        for setting in [
            "core.hooksPath=/dev/null",
            "commit.gpgSign=false",
            "gc.auto=0",
            "maintenance.auto=false",
        ] {
            command.args(["-c", setting]);
        }
        let output = timeout(LIMIT, command.args(args).output())
            .await
            .context("Git timed out")??;
        ensure!(output.status.success(), "Git {} failed", args[0]);
        Ok(String::from_utf8(output.stdout)?)
    }

    fn available(&self) -> Result<()> {
        for name in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_LOG",
            "rebase-merge",
            "rebase-apply",
            "index.lock",
        ] {
            ensure!(
                !exists(&self.admin.join(name)),
                "another Git operation is in progress"
            );
        }
        Ok(())
    }

    /// Two-letter status by name. A name with both a staged deletion and an
    /// untracked replacement has two records and is refused.
    async fn changes(&self, scope: &BTreeSet<&'static str>) -> Result<BTreeMap<String, String>> {
        let mut args = vec![
            "status",
            "--porcelain=v1",
            "--no-renames",
            "--untracked-files=all",
            "-z",
            "--",
        ];
        args.extend(scope);
        let text = self.git(&args).await?;
        let mut found = BTreeMap::new();
        for record in text.split_terminator('\0') {
            let (code, name) = record
                .split_at_checked(3)
                .context("unexpected Git status")?;
            let code = code.trim_end_matches(' ');
            let simple = matches!(
                code,
                "??" | " A" | " M" | " D" | " T" | "A" | "M" | "D" | "T"
            );
            ensure!(
                simple && found.insert(name.to_owned(), code.to_owned()).is_none(),
                "{name} has conflicting or partially staged changes"
            );
        }
        Ok(found)
    }

    async fn record(
        &self,
        scope: &BTreeSet<&'static str>,
        added: &BTreeSet<&'static str>,
    ) -> Result<bool> {
        if !added.is_empty() {
            // Force past ignore rules, which must not hide the bot's own file.
            let mut args = vec!["add", "--force", "--intent-to-add", "--"];
            args.extend(added);
            self.git(&args).await?;
        }
        let changed = self.changes(scope).await?;
        if changed.is_empty() {
            return Ok(false);
        }
        // Everything else that is staged stays staged.
        let mut args = vec![
            "commit",
            "--only",
            "--quiet",
            "--no-verify",
            "-m",
            MIGRATION_SUBJECT,
            "--",
        ];
        args.extend(changed.keys().map(String::as_str));
        self.git(&args).await?;
        Ok(true)
    }
}

/// Bring one disposable checkout to AGENTS.md. The caller holds its lock and
/// has chosen this checkout for a turn. An error leaves its files as found.
pub async fn migrate(root: &Path, directory: &Path, stateless: bool) -> Result<Migration> {
    if real_directory(directory) && !exists(&directory.join(".git")) {
        return Ok(Migration::Kept("not a Git checkout"));
    }
    let checkout = Checkout::open(root, directory).await?;
    let plan = match plan(&checkout.directory, stateless)? {
        Ok(plan) => plan,
        Err(reason) => return Ok(Migration::Kept(reason)),
    };
    let pending = checkout.changes(&plan.scope).await?;
    if plan.writes.is_empty() && plan.removals.is_empty() && pending.is_empty() {
        return Ok(Migration::Current);
    }
    let replaced = |name: &str| {
        exists(&checkout.directory.join(name))
            || plan.writes.iter().any(|(write, _)| *write == name)
    };
    for (name, code) in &pending {
        ensure!(
            code != "D" || !replaced(name),
            "{name} has a staged deletion and a replacement"
        );
    }
    checkout.available()?;
    checkout
        .git(&["symbolic-ref", "--quiet", "HEAD"])
        .await
        .context("the checkout is not on a branch")?;
    checkout
        .git(&["rev-parse", "--quiet", "--verify", "HEAD^{commit}"])
        .await?;
    let mut args = vec!["ls-files", "-z", "--"];
    args.extend(&plan.scope);
    let listed = checkout.git(&args).await?;
    let tracked: BTreeSet<_> = listed.split_terminator('\0').collect();

    let mut undo = Undo {
        directory: &checkout.directory,
        before: Vec::new(),
    };
    undo.apply(&plan)?;
    let added: BTreeSet<_> = plan
        .scope
        .iter()
        .copied()
        .filter(|name| !tracked.contains(name) && exists(&checkout.directory.join(name)))
        .collect();
    match checkout.record(&plan.scope, &added).await {
        Ok(committed) => {
            undo.before.clear();
            drop(undo);
            if !committed {
                return Ok(Migration::Current);
            }
            let head = checkout.git(&["rev-parse", "HEAD"]).await?;
            Ok(Migration::Committed(head.trim_end().to_owned()))
        }
        Err(error) => {
            drop(undo);
            if !added.is_empty() {
                let mut args = vec!["reset", "--quiet", "--"];
                args.extend(&added);
                let _ = checkout.git(&args).await;
            }
            Err(error)
        }
    }
}

/// Send a waiting migration commit to the checkout's origin, which must be a
/// plain path to a repository in the same temporary root. None means that no
/// commit waits. Unrelated local commits are never sent along with it.
pub async fn publish(root: &Path, directory: &Path) -> Result<Option<String>> {
    let checkout = Checkout::open(root, directory).await?;
    checkout.available()?;
    let head = checkout.git(&["symbolic-ref", "--quiet", "HEAD"]).await?;
    let reference = head.trim_end();
    let branch = reference
        .strip_prefix("refs/heads/")
        .context("the checkout is not on a branch")?;
    let upstream = checkout
        .git(&["rev-parse", "--symbolic-full-name", "@{upstream}"])
        .await
        .context("the branch has no upstream")?;
    ensure!(
        upstream.trim_end().strip_prefix("refs/remotes/origin/") == Some(branch),
        "the branch tracks a different one"
    );
    let waiting = checkout
        .git(&[
            "log",
            "--no-show-signature",
            "--format=%H %s",
            "@{upstream}..HEAD",
        ])
        .await?;
    let mut commits = waiting.lines();
    let Some(commit) = commits.next() else {
        return Ok(None);
    };
    let (id, subject) = commit.split_once(' ').context("unexpected Git log")?;
    ensure!(
        subject == MIGRATION_SUBJECT && commits.next().is_none(),
        "other local commits are unpublished"
    );
    let address = checkout
        .git(&["remote", "get-url", "--push", "--all", "origin"])
        .await?;
    let mut addresses = address.lines();
    let receiver = Path::new(addresses.next().context("origin has no address")?);
    ensure!(
        addresses.next().is_none()
            && receiver.is_absolute()
            && receiver.canonicalize()?.starts_with(&checkout.root),
        "origin is outside the temporary root"
    );
    let mapping = format!("{id}:{reference}");
    checkout
        .git(&[
            "push",
            "--quiet",
            "--no-verify",
            "--recurse-submodules=no",
            "--receive-pack=git-receive-pack",
            "origin",
            &mapping,
        ])
        .await
        .context("the migration commit is still local")?;
    Ok(Some(id.to_owned()))
}
