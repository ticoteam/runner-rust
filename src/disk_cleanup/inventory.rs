use super::{
    DAY, Ledger, Request, Session, Snapshot, Sweep, boundaries::holds, folders, repository,
    safety::*,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Eq, PartialEq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Tmp,
    FinishedTaskCache,
    OrphanedBotData,
    MigratedCache,
    HomeCache,
    Git,
    DockerBuildCache,
    IdleSessionWorktree,
    MovedSessionWorktree,
}

pub(super) const CACHES: &[&str] = &[
    ".cache/bazel",
    ".cache/ccache",
    ".cache/go-build",
    ".cache/node-gyp",
    ".cache/pip",
    ".cache/pypoetry/cache",
    ".cache/sccache",
    ".cache/uv",
    ".cache/yarn",
    ".cargo/git/checkouts",
    ".cargo/registry/cache",
    ".cargo/registry/src",
    ".gradle/caches",
    ".local/share/pnpm/store",
    ".m2/repository",
    ".npm/_cacache",
    ".yarn/berry/cache",
    "go/pkg/mod/cache/download",
];

fn children(root: &Path, dir: &Path) -> Vec<PathBuf> {
    if !directory(root, dir) {
        return vec![];
    }
    let mut entries: Vec<_> = root
        .join(dir)
        .read_dir()
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| dir.join(entry.file_name()))
        .collect();
    entries.sort();
    entries
}

fn name(path: &Path) -> &str {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

fn reserved(path: &Path) -> bool {
    let entry = name(path);
    entry.is_empty()
        || entry.starts_with('.')
        || entry.strip_prefix("tico-").is_some_and(|suffix| {
            [
                "agy-",
                "claude-models-",
                "claude-reap-",
                "config-read-",
                "credentials-",
                "empty-hooks-",
                "make-page-",
                "merge-attributes-",
                "personal-",
                "plan-models-",
                "plan-usage-",
                "screen-",
                "trust-",
                "turn-chrome-",
                "turn-screen-",
                "git-trust-",
                "sudoers.",
            ]
            .iter()
            .any(|p| suffix.starts_with(p))
        })
}

pub(super) fn managed(root: &Path, base: &Path, live: &Snapshot) -> bool {
    base.parent() == Some(Path::new("workspace/repos"))
        && !name(base).starts_with('.')
        && directory(root, &base.join(".git"))
        && file(&root.join(base).join(".git/tico-managed"))
        && !live.mounts_unknown
        && ![&live.locked, &live.keep, &live.mounts]
            .iter()
            .any(|set| overlaps(base, set))
        && !repository::git_locked(&root.join(base).join(".git"))
}

pub(super) fn detail(row: &Value) -> Value {
    match &row["detail_json"] {
        Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
        metadata => metadata.clone(),
    }
}

pub(super) fn flag(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

pub(super) fn closed(row: &Value, detail: &Value) -> bool {
    matches!(
        row["task_status"].as_str(),
        Some("closed" | "done" | "declined")
    ) || row["bot_state"] == "archived"
        || flag(&detail["delete_requested"])
        || flag(&detail["left_behind"])
}

pub(crate) fn rebuildable(path: &Path) -> bool {
    let folder = name(path).to_lowercase();
    folder == "node_modules"
        || folder.starts_with("pytest-of-")
        || (folder.starts_with("tmp") && folder.contains("pytest"))
        || file(&path.join("pyvenv.cfg"))
        || text(&path.join("CACHEDIR.TAG"))
            .is_some_and(|tag| tag.starts_with("Signature: 8a477f597d28d172789f06886806bc55"))
}

fn generated(project: &Path, path: &Path) -> bool {
    project
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() || m.is_dir())
        && file(&project.join("package.json"))
        && file(&project.join("package-lock.json"))
        && match name(path) {
            ".next" => file(&path.join("BUILD_ID")) && file(&path.join("build-manifest.json")),
            "node_modules" => file(&path.join(".package-lock.json")),
            _ => false,
        }
}

fn departed(path: &Path, snap: &Snapshot) -> bool {
    let Some(stem) = name(path).strip_suffix(".data") else {
        return false;
    };
    let Some(bot) = stem
        .strip_prefix("bot-")
        .or_else(|| stem.strip_prefix("emp-"))
    else {
        return false;
    };
    !bot.is_empty()
        && !snap.busy(bot, "")
        && snap.assigned.as_ref().is_some_and(|a| !a.contains(stem))
        && snap.held.as_ref().is_some_and(|h| !holds(path, h))
        && !overlaps(path, &snap.locked)
}

fn published(root: &Path, snap: &Snapshot, checkout: &Path) -> bool {
    if !snap.published.contains(checkout)
        || overlaps(checkout, &snap.locked)
        || !snap.evidence.confirms(root, checkout, snap)
    {
        return false;
    }
    let git = checkout.join(".git");
    let directory = directory(root, &git);
    if !directory {
        return file(&root.join(git)) && repository::linked_idle(root, checkout, snap);
    }
    UNFINISHED.iter().all(|marker| {
        root.join(&git)
            .join(marker)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

#[derive(Clone)]
enum Policy {
    Temporary,
    Home,
    Task(PathBuf),
    Orphan(PathBuf),
    Generated(PathBuf),
    Session {
        bot: String,
        task: String,
        closed: bool,
        idle: u64,
    },
}

pub(super) struct Candidate {
    pub kind: Kind,
    pub bytes: u64,
    pub rel: PathBuf,
    policy: Policy,
    newest: u64,
    order: (u8, u64),
    members: std::collections::BTreeMap<PathBuf, [u8; 32]>,
}

impl Candidate {
    fn eligible(
        &self,
        root: &Path,
        snap: &Snapshot,
        sweep: Sweep,
        scan: &Scan,
    ) -> Result<(), &'static str> {
        if let Some(why) = scan.reason {
            return Err(why);
        }
        if snap.held.is_none() && !matches!(&self.policy, Policy::Task(_)) {
            return Err("in_use");
        }
        let old = |age| scan.newest < snap.now.saturating_sub(age);
        let path = root.join(&self.rel);
        match &self.policy {
            Policy::Temporary => {
                if !old(if sweep == Sweep::Low { 4 * 3600 } else { DAY }) {
                    return Err("recent");
                }
            }
            Policy::Home => {
                if scan.bytes == 0 || !directory(root, &self.rel) {
                    return Err("changed");
                }
            }
            Policy::Task(folder) => {
                if !directory(root, &self.rel) || !rebuildable(&path) {
                    return Err("in_use");
                }
                if overlaps(&self.rel, &snap.tracked)
                    || self
                        .rel
                        .ancestors()
                        .skip(1)
                        .take_while(|p| p.starts_with(folder))
                        .any(|dir| {
                            root.join(dir).join(".git").symlink_metadata().is_ok()
                                && !(published(root, snap, dir)
                                    && repository::unedited(root, dir, &self.rel, snap))
                        })
                {
                    return Err("unsaved_work");
                }
            }
            Policy::Generated(data) => {
                let project = self.rel.parent().unwrap();
                if !departed(data, snap)
                    || !directory(root, &self.rel)
                    || !generated(&root.join(project), &path)
                    || scan.shared
                    || shared(root, &self.rel)
                {
                    return Err("in_use");
                }
                if !old(DAY) {
                    return Err("recent");
                }
                if !published(root, snap, project) || overlaps(&self.rel, &snap.tracked) {
                    return Err("unsaved_work");
                }
            }
            Policy::Orphan(data) => {
                if !departed(data, snap) || !directory(root, &self.rel) {
                    return Err("in_use");
                }
                // One checkout from a mixed folder must still be one.
                if self.rel != *data && !scan.repos.contains(&self.rel) {
                    return Err("changed");
                }
                if !old(DAY) {
                    return Err("recent");
                }
                // The publication verdict covers files. It says nothing about links.
                if scan
                    .links
                    .iter()
                    .any(|link| scan.repos.iter().any(|repo| link.starts_with(repo)))
                {
                    return Err("changed");
                }
                if scan.repos.iter().any(|repo| !published(root, snap, repo)) {
                    return Err("unsaved_work");
                }
            }
            Policy::Session {
                bot,
                task,
                closed,
                idle,
            } => {
                if !snap.sessions.iter().any(|s| {
                    s.bot == *bot
                        && s.task == *task
                        && s.closed == *closed
                        && s.idle_seconds == *idle
                }) || snap.busy(bot, task)
                    || !directory(root, &self.rel)
                {
                    return Err("in_use");
                }
                if self.kind == Kind::MovedSessionWorktree && !moved(snap, bot) {
                    return Err("in_use");
                }
                if !snap.published.contains(&self.rel)
                    || scan.repos.iter().any(|repo| !published(root, snap, repo))
                {
                    return Err("unsaved_work");
                }
            }
        }
        Ok(())
    }

    pub(super) fn remove(
        &self,
        root: &Path,
        planned: &Snapshot,
        snap: &Snapshot,
        sweep: Sweep,
    ) -> Result<u64, &'static str> {
        let _locks = match &self.policy {
            Policy::Task(folder) => Some(folders::hold(root, folder, planned, snap)?),
            _ => None,
        };
        let checked = inspect(root, &self.rel, self.kind, snap);
        self.eligible(root, snap, sweep, &checked)?;
        if (checked.newest, checked.bytes) != (self.newest, self.bytes)
            || checked.members != self.members
        {
            return Err("changed");
        }
        let path = root.join(&self.rel);
        if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
        .map_err(|_| "changed")?;
        Ok(checked.bytes)
    }
}

fn moved(snap: &Snapshot, bot: &str) -> bool {
    snap.assigned
        .as_ref()
        .is_some_and(|a| !a.contains(&format!("bot-{bot}")) && !a.contains(&format!("emp-{bot}")))
}

fn shared(root: &Path, target: &Path) -> bool {
    for base in ["workspace", "home"] {
        for data in children(root, Path::new(base)) {
            if !name(&data).ends_with(".data") {
                continue;
            }
            let mut stack = vec![(data, 0)];
            while let Some((dir, depth)) = stack.pop() {
                for child in children(root, &dir) {
                    if let Ok(link) = root.join(&child).read_link() {
                        let resolved = root.join(&dir).join(link);
                        if resolved.starts_with(root.join(target))
                            || root.join(target).starts_with(&resolved)
                            || resolved
                                .components()
                                .any(|p| p == std::path::Component::ParentDir)
                        {
                            return true;
                        }
                    } else if depth < 2
                        && !name(&child).starts_with('.')
                        && name(&child) != "node_modules"
                        && directory(root, &child)
                    {
                        stack.push((child, depth + 1));
                    }
                }
            }
        }
    }
    false
}

struct Kept {
    kind: Kind,
    why: &'static str,
    scan: Scan,
}

struct Planner<'a> {
    root: &'a Path,
    snap: &'a Snapshot,
    sweep: Sweep,
    tally: &'a mut Ledger,
    candidates: Vec<Candidate>,
}

impl Planner<'_> {
    fn consider(&mut self, rel: PathBuf, policy: Policy) {
        match self.judge(rel, policy) {
            Ok(item) => self.candidates.push(item),
            Err(kept) => self.tally.retain(kept.kind, kept.why, kept.scan.bytes),
        }
    }

    /// A departed bot's folder goes whole when everything in it may go.
    /// Otherwise each published checkout is judged by itself. A checkout or
    /// bare repository that stays keeps whatever is nested inside it, and
    /// shared Git objects keep every checkout. Returns the planned paths.
    fn departed_data(&mut self, data: &Path) -> Vec<PathBuf> {
        let policy = Policy::Orphan(data.to_owned());
        let folder = match self.judge(data.to_owned(), policy.clone()) {
            Ok(item) => {
                self.candidates.push(item);
                return vec![data.to_owned()];
            }
            Err(kept) => *kept,
        };
        let mut scan = folder.scan;
        scan.repos.sort();
        let borrows = scan.repos.iter().chain(&scan.bares).any(|repo| {
            [".git/objects/info/alternates", "objects/info/alternates"]
                .iter()
                .any(|file| self.root.join(repo).join(file).symlink_metadata().is_ok())
        });
        let (mut planned, mut stays) = (vec![], scan.bares);
        let mut left = scan.bytes;
        let mut explained = false;
        if !borrows && !scan.incomplete {
            for repo in scan.repos {
                if repo == data {
                    break;
                }
                if stays.iter().chain(&planned).any(|p| repo.starts_with(p)) {
                    continue;
                }
                match self.judge(repo.clone(), policy.clone()) {
                    Ok(item) => {
                        left = left.saturating_sub(item.bytes);
                        self.candidates.push(item);
                        planned.push(repo);
                    }
                    Err(kept) => {
                        self.tally.retain(kept.kind, kept.why, kept.scan.bytes);
                        explained = true;
                        stays.push(repo);
                    }
                }
            }
        }
        if !explained {
            self.tally.retain(folder.kind, folder.why, left);
        }
        planned
    }

    fn judge(&self, rel: PathBuf, policy: Policy) -> Result<Candidate, Box<Kept>> {
        let (stage, kind) = match &policy {
            Policy::Temporary => (4, Kind::Tmp),
            Policy::Home => (6, Kind::HomeCache),
            Policy::Generated(_) => (2, Kind::MigratedCache),
            Policy::Task(_) => (3, Kind::FinishedTaskCache),
            Policy::Orphan(_) => (5, Kind::OrphanedBotData),
            Policy::Session { bot, .. } if moved(self.snap, bot) => (0, Kind::MovedSessionWorktree),
            Policy::Session { closed, .. } => {
                (if *closed { 7 } else { 8 }, Kind::IdleSessionWorktree)
            }
        };
        let scan = inspect(self.root, &rel, kind, self.snap);
        let order = match &policy {
            Policy::Temporary | Policy::Generated(_) => (stage, scan.newest),
            Policy::Session { idle, .. } => (stage, !*idle),
            Policy::Orphan(_) if !scan.repos.is_empty() => (1, !scan.bytes),
            _ => (stage, !scan.bytes),
        };
        let mut item = Candidate {
            kind,
            bytes: scan.bytes,
            rel,
            policy,
            newest: scan.newest,
            order,
            members: Default::default(),
        };
        match item.eligible(self.root, self.snap, self.sweep, &scan) {
            Ok(()) => {
                item.members = scan.members;
                Ok(item)
            }
            Err(why) => Err(Box::new(Kept { kind, why, scan })),
        }
    }

    fn caches(&mut self, base: &Path, generated_only: bool) {
        let limit = if generated_only { 2 } else { 5 };
        let mut pending = vec![(base.to_owned(), 0)];
        while let Some((dir, depth)) = pending.pop() {
            for child in children(self.root, &dir) {
                if matches!(name(&child), ".git" | ".left-behind") || !directory(self.root, &child)
                {
                    continue;
                }
                let path = self.root.join(&child);
                if generated_only && matches!(name(&child), "node_modules" | ".next") {
                    if generated(&self.root.join(&dir), &path) {
                        self.consider(child, Policy::Generated(base.to_owned()));
                    }
                } else if !generated_only && rebuildable(&path) {
                    self.consider(child, Policy::Task(base.to_owned()));
                } else if depth < limit && !(generated_only && name(&child).starts_with('.')) {
                    pending.push((child, depth + 1));
                }
            }
        }
    }

    fn pressure(&mut self, requests: &mut Vec<Request>) {
        for row in &self.snap.worktrees {
            let detail = detail(row);
            if let Some(id) = row["id"].as_str()
                && closed(row, &detail)
                && row["state"] != "removed"
                && flag(&detail["cleanup_requested"])
                && !flag(&detail["cleanup_gave_up"])
                && !self.snap.queued_links.contains(id)
            {
                requests.push(Request::Expedite(id.to_owned()));
            }
        }
        for folder in children(self.root, Path::new("workspace/tasks")) {
            if !name(&folder).starts_with('.') && folders::eligible(self.snap, &folder) {
                self.caches(&folder, false);
            }
        }
        for session in &self.snap.sessions {
            let Session {
                bot,
                task,
                closed,
                idle_seconds,
            } = session;
            if ![bot, task]
                .iter()
                .all(|v| relative(Path::new(v)) && Path::new(v).components().count() == 1)
                || (!moved(self.snap, bot) && !*closed && *idle_seconds < DAY)
            {
                continue;
            }
            let rel = Path::new("workspace/sessions")
                .join(format!("bot-{bot}"))
                .join(task);
            if directory(self.root, &rel) {
                self.consider(
                    rel,
                    Policy::Session {
                        bot: bot.clone(),
                        task: task.clone(),
                        closed: *closed,
                        idle: *idle_seconds,
                    },
                );
            }
        }
    }
}

pub(super) fn plan(
    root: &Path,
    snap: &Snapshot,
    sweep: Sweep,
    requests: &mut Vec<Request>,
    tally: &mut Ledger,
) -> Vec<Candidate> {
    let mut planner = Planner {
        root,
        snap,
        sweep,
        tally,
        candidates: Vec::new(),
    };
    if sweep == Sweep::Low {
        planner.pressure(requests);
    }
    if snap.held.is_some() {
        for dir in children(root, Path::new("workspace")) {
            if !departed(&dir, snap) || !directory(root, &dir) {
                continue;
            }
            let planned = if sweep == Sweep::Generated {
                vec![]
            } else {
                planner.departed_data(&dir)
            };
            if sweep != Sweep::Daily && !planned.contains(&dir) {
                planner.caches(&dir, true);
                // These go with the checkout around them.
                planner.candidates.retain(|c| {
                    c.kind != Kind::MigratedCache || !planned.iter().any(|p| c.rel.starts_with(p))
                });
            }
        }
        if sweep != Sweep::Generated {
            for path in children(root, Path::new("tmp")) {
                // A link at the top is not an old folder. Leave it be.
                let link = root.join(&path).read_link().is_ok();
                if !reserved(&path) && !link {
                    planner.consider(path, Policy::Temporary);
                }
            }
            for cache in CACHES {
                let rel = Path::new("home").join(cache);
                if directory(root, &rel) {
                    planner.consider(rel, Policy::Home);
                }
            }
        }
    }
    planner.candidates.sort_by_key(|candidate| candidate.order);
    planner.candidates
}
