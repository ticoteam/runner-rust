//! Durable provider bindings for the synthetic runner. Persist identifiers,
//! disposition flags, prompt digests and counts. The delivery journal owns replies.
use crate::{
    hub::segment,
    providers,
    services::PromptState,
    state::{self, Store},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{error::Error, fmt, sync::Mutex};
use uuid::Uuid;

mod acp;
pub(crate) use acp::Pairing;
mod legacy;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn flag(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn digest(v: Value) -> String {
    format!("{:x}", Sha256::digest(v.to_string()))
}

pub(crate) fn valid_thread(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.starts_with('-')
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
}

#[derive(Debug)]
pub struct LostThread;
impl fmt::Display for LostThread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The exact continuation thread is unavailable. Review the previous work.")
    }
}
impl Error for LostThread {}

/// Select the job's original provider before account admission. The local
/// binding still has to match in open(), including the selected profile.
pub fn apply_source(attempt: &mut Value) -> Result<()> {
    let saved = &attempt["source_continuation"];
    if saved.is_null() {
        return Ok(());
    }
    let thread = text(&saved["thread_id"]);
    if !valid_thread(thread)
        || text(&attempt["job_id"]).is_empty()
        || (!text(&attempt["continue_thread"]).is_empty() && attempt["continue_thread"] != thread)
        || !saved["profile"].is_string()
        || !saved["reasoning_effort"].is_string()
        || ["runtime", "harness", "model"]
            .iter()
            .any(|k| text(&saved[*k]).is_empty())
    {
        return Err(LostThread.into());
    }
    let mut config = attempt["config"].clone();
    let map = config
        .as_object_mut()
        .context("missing continuation configuration")?;
    for field in ["runtime", "harness", "model", "reasoning_effort"] {
        map.insert(field.into(), saved[field].clone());
    }
    map.remove("task_model_fallback");
    map.remove("primary_held");
    map.insert("fallback".into(), json!(false));
    attempt["continue_thread"] = json!(thread);
    attempt["config"] = config;
    Ok(())
}

pub fn may_fallback(attempt: &Value, limited: bool, used_tool: bool, has_text: bool) -> bool {
    limited
        && !used_tool
        && !has_text
        && text(&attempt["continue_thread"]).is_empty()
        && attempt["source_continuation"].is_null()
        && attempt["config"]["fallback"] != false
        && attempt["config"]["fallback"]["off"] != true
}

struct Scope {
    room: String,
    legacy: Option<legacy::Keys>,
    epoch: Option<(String, i64)>,
    fence: Option<i64>,
    disposable: bool,
    page: bool,
    task: bool,
    native: bool,
}

fn scope(a: &Value) -> Scope {
    let c = &a["conversation"];
    let cfg = &a["config"];
    let task_id = [&a["task"]["session_task_id"], &a["task"]["id"]]
        .into_iter()
        .map(text)
        .find(|s| !s.is_empty());
    let root = text(&c["root_id"]);
    let private = c["audience_class"] == "private";
    let restricted = private
        || a["task"]["private"] == true
        || a["task"]["private"].as_i64().is_some_and(|v| v != 0);
    let shared = cfg["session"] == "bot" && cfg["stateless"] != true;
    // A page belongs to its request, even when the claim names a chat or task.
    let page = a["make_page"]["task"].is_object();
    let task = !page && task_id.is_some() && (!shared || restricted);
    let by_room = cfg["session"] == "task" || (cfg["session"].is_null() && a["bot"] == "botops");
    let key = if page {
        json!(["page", a["id"]])
    } else if task {
        json!(["task", task_id])
    } else if !root.is_empty() && task_id.is_none() {
        if shared && !private {
            json!(["public"])
        } else {
            json!(["root", root, private])
        }
    } else if by_room || private || c["scope"] == "personal" {
        json!(["conversation", c["id"]])
    } else {
        json!(["bot"])
    };
    let bot_epoch = matches!(text(&key[0]), "bot" | "public")
        .then(|| a["bot_session_epoch"].as_i64())
        .flatten();
    let epoch = bot_epoch.map(|e| (String::new(), e)).or_else(|| {
        let id = if root.is_empty() {
            text(&c["id"])
        } else {
            root
        };
        // An empty source is reserved for the bot-wide counter.
        (!id.is_empty())
            .then(|| a["session_epoch"].as_i64())
            .flatten()
            .map(|epoch| (id.to_owned(), epoch))
    });
    let disposable = text(&a["lane"]).starts_with("entity:")
        || page
        || (cfg["stateless"] == true && task_id.is_none())
        || !text(&a["message"]["refs"]["live_meeting"]["voice_call"]).is_empty();
    Scope {
        room: digest(json!([a["bot"], a["principal"], key, c["owner_actor"]])),
        legacy: legacy::Keys::for_room(a, &key),
        epoch,
        fence: a["session_fence"].as_i64(),
        disposable,
        page,
        task,
        native: matches!(text(&key[0]), "root" | "public"),
    }
}

pub(crate) fn database(store: &Store) -> Result<Connection> {
    let dir = state::temporary(&store.0)?;
    let path = dir.join("continuity.sqlite");
    for suffix in ["", "-journal", "-wal", "-shm"] {
        ensure!(
            !dir.join(format!("continuity.sqlite{suffix}")).is_symlink(),
            "invalid session state"
        );
    }
    let db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS rooms(room TEXT PRIMARY KEY, epoch INTEGER, fence INTEGER);
         CREATE TABLE IF NOT EXISTS room_epochs(
           room TEXT NOT NULL, source TEXT NOT NULL, epoch INTEGER NOT NULL,
           PRIMARY KEY(room, source));
         CREATE TABLE IF NOT EXISTS legacy_consumed(binding TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS bindings(
           slot TEXT PRIMARY KEY, room TEXT NOT NULL, side INTEGER NOT NULL, nonce TEXT NOT NULL,
           owner TEXT, thread TEXT, cursor TEXT, interrupted INTEGER DEFAULT 0,
           away INTEGER DEFAULT 0, refusal TEXT, proposal TEXT, job TEXT);
         CREATE TABLE IF NOT EXISTS prompts(
           slot TEXT PRIMARY KEY REFERENCES bindings(slot) ON DELETE CASCADE,
           digests TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS claude_plans(
           slot TEXT PRIMARY KEY REFERENCES bindings(slot) ON DELETE CASCADE,
           account TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS by_room ON bindings(room);
         CREATE INDEX IF NOT EXISTS by_attempt ON bindings(owner);",
    )?;
    db.execute_batch(acp::SCHEMA)?;
    Ok(db)
}

// Observe an explicit Clear before launching anything. A claim from an older
// hub that lacks one counter must not undo a fence learned from a newer hub.
// Several conversations can share a room. Compare each counter only with
// earlier values from the same source, or their turns would clear each other.
fn observe(db: &Connection, scope: &Scope) -> Result<(bool, bool)> {
    let room = &scope.room;
    let (epoch, fence): (Option<i64>, Option<i64>) = db
        .query_row(
            "SELECT epoch,fence FROM rooms WHERE room=?1",
            [room],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    let next = scope.epoch.as_ref().map(|(_, n)| *n);
    let mut clear = false;
    if let Some((source, n)) = &scope.epoch {
        let seen: Option<i64> = db
            .query_row(
                "SELECT epoch FROM room_epochs WHERE room=?1 AND source=?2",
                params![room, source],
                |row| row.get(0),
            )
            .optional()?;
        // Earlier stores and the shared import keep one counter without its
        // source. Give it to the first source observed in that room.
        let tracked: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM room_epochs WHERE room=?1)",
            [room],
            |row| row.get(0),
        )?;
        let prior = seen.or(epoch.filter(|_| !tracked));
        clear = *n != prior.unwrap_or_default();
        db.execute(
            "INSERT OR REPLACE INTO room_epochs(room,source,epoch) VALUES(?1,?2,?3)",
            params![room, source, n],
        )?;
    }
    let reset = clear || scope.fence.is_some_and(|n| n != fence.unwrap_or_default());
    if reset {
        db.execute("DELETE FROM bindings WHERE room=?1", [room])?;
        if let Some(keys) = &scope.legacy {
            keys.consume(db, "")?;
        }
    }
    db.execute(
        "INSERT OR REPLACE INTO rooms VALUES(?1,?2,?3)",
        params![room, next.or(epoch), scope.fence.or(fence)],
    )?;
    Ok((clear, reset))
}

// Old Pi and Antigravity slots hashed the raw effort ("" for the default).
// Prefer an exact old binding or a unique known candidate. Never guess among
// several histories or move a reservation that is awaiting settlement.
fn effort_slot(
    tx: &rusqlite::Transaction<'_>,
    canonical: String,
    required: &str,
    effort: &str,
    release: bool,
    old_slot: impl Fn(&str) -> String,
) -> Result<String> {
    let thread = |slot: &str| {
        tx.query_row(
            "SELECT coalesce(thread,'') FROM bindings WHERE slot=?1",
            [slot],
            |row| row.get::<_, String>(0),
        )
        .optional()
    };
    let current = thread(&canonical)?;
    if current.is_some() && (required.is_empty() || current.as_deref() == Some(required)) {
        return Ok(canonical);
    }
    let mut candidate = None;
    let known = [
        "", "low", "medium", "high", "xhigh", "max", "minimal", "none", "off",
    ];
    for level in std::iter::once(effort).chain(known) {
        let old = old_slot(level);
        let Some(saved) = thread(&old)? else {
            continue;
        };
        if !required.is_empty() && saved != required {
            continue;
        }
        if release || current.is_some() {
            // A release checks for any old history without adopting it.
            // An explicit continuation can still name a different old thread.
            return Ok(old);
        }
        if candidate.is_some() {
            return Ok(canonical);
        }
        candidate = Some(old);
        if level == effort {
            break;
        }
    }
    if let Some(old) = candidate {
        move_slot(tx, &old, &canonical)?;
    }
    Ok(canonical)
}

fn move_slot(tx: &Connection, old: &str, canonical: &str) -> Result<()> {
    // The existing prompts foreign key has no ON UPDATE action. Defer
    // its check until both rows have moved in this same transaction.
    tx.execute_batch("PRAGMA defer_foreign_keys=ON;")?;
    ensure!(
        tx.execute(
            "UPDATE bindings SET slot=?1 WHERE slot=?2 AND owner IS NULL",
            params![canonical, old],
        )? == 1,
        "session is still in use"
    );
    tx.execute(
        "UPDATE prompts SET slot=?1 WHERE slot=?2",
        params![canonical, old],
    )?;
    Ok(())
}

// Only the selected Claude grant may vary. Keep the full account digest
// for process isolation and for looking up this plan's pre-switch binding.
fn shared_claude_session(binding: &Value, settings: &Value) -> Option<(String, bool)> {
    if !matches!(text(&settings["runtime"]), "claude" | "claude-code")
        || settings["source"] != "subscription"
        || text(&settings["subscription"]).is_empty()
    {
        return None;
    }
    let mut room = binding.clone();
    let mut grants = room["subscriptions"]
        .as_array_mut()?
        .iter_mut()
        .filter(|grant| grant["runtime"] == "claude");
    let selected = grants.next()?;
    if selected["id"] != settings["subscription"] || grants.next().is_some() {
        return None;
    }
    let revision_known = selected["revision"].is_u64();
    *selected = json!({"runtime":"claude"});
    let mut shared = settings.clone();
    shared["subscription"] = Value::Null;
    Some((state::session(&room, &shared), revision_known))
}

#[derive(Default)]
struct Saved {
    prompt: PromptState,
    job: Option<String>,
    thread: Option<String>,
    cursor: Option<String>,
    interrupted: bool,
    away: bool,
    refusal: Option<String>,
    needs_history: bool,
}

#[derive(Serialize, Deserialize)]
struct Proposal {
    #[serde(default)]
    logical: Option<String>,
    #[serde(default)]
    prompt: PromptState,
    discard: bool,
    job: Option<String>,
    thread: Option<String>,
    cursor: Option<String>,
    interrupted: bool,
    refusal: Option<String>,
}

/// The process confirmed its first session, but its response and cursor
/// still belong to the completion transaction. A later clear or a different
/// owner makes this write a no-op.
pub(crate) struct FirstSession {
    slot: String,
    nonce: String,
}

impl FirstSession {
    pub(crate) fn remember(self, store: &Store, owner: &str, thread: &str) -> Result<()> {
        ensure!(valid_thread(thread), "invalid provider session");
        database(store)?.execute(
            "UPDATE bindings SET thread=?1 WHERE slot=?2 AND nonce=?3 AND owner=?4
               AND side=0 AND thread IS NULL AND proposal IS NULL",
            params![thread, self.slot, self.nonce, owner],
        )?;
        Ok(())
    }
}

pub struct Plan {
    logical: Option<String>,
    pub key: String,
    pub keep: bool,
    store: Store,
    id: String,
    slot: Option<String>,
    previous: Saved,
    side: bool,
    chat_side: bool,
    source: Option<Value>,
    job: Option<String>,
    why: Option<&'static str>,
    resume_detail: Option<&'static str>,
    cursor: Option<String>,
    replay: bool,
    clear: bool,
    model: String,
    runtime: String,
    task: bool,
    draft: Mutex<PromptState>,
}

impl Plan {
    /// A plan change can rotate the working home while retaining the same
    /// conversation. Its previous writer still belongs to this slot.
    pub(crate) fn writer_lane(&self) -> &str {
        self.slot.as_deref().unwrap_or(&self.key)
    }

    pub fn native_goal(&self) -> Option<&str> {
        self.previous.prompt.native_goal.as_deref()
    }
    pub fn set_native_goal(&mut self, revision: Option<String>) {
        self.draft.get_mut().unwrap().native_goal = revision;
    }

    pub fn open(
        store: &Store,
        attempt: &Value,
        settings: &mut Value,
        secondary: bool,
    ) -> Result<Self> {
        let id = segment(text(&attempt["id"]))?.to_owned();
        let scope = scope(attempt);
        let required = text(&attempt["continue_thread"]);
        let source = &attempt["source_continuation"];
        let side = secondary
            || source.is_object()
            || (scope.task && flag(&attempt["config"]["task_model_fallback"]));
        let fork = text(&attempt["fork_thread"]);
        let release = required.is_empty()
            && !scope.disposable
            && !side
            && (!fork.is_empty() || flag(&attempt["fresh_session"]));
        let job = text(&attempt["job_id"]);
        let model = text(&settings["model"]).to_owned();
        let runtime = text(&settings["runtime"]).to_owned();
        let forked = release
            && !fork.is_empty()
            && matches!(runtime.as_str(), "codex" | "claude" | "claude-code");
        if forked {
            ensure!(valid_thread(fork), "invalid fork identifier");
        }
        let harness = settings["harness"].as_str().unwrap_or(&runtime).to_owned();
        let profile = text(&settings["profile"]).to_owned();
        // The source descriptor and the process compatibility check must
        // agree with the setting actually sent to the Codex app server.
        let effort = if runtime == "codex" {
            crate::providers::Adapter::effective_effort(settings)
        } else {
            text(&settings["reasoning_effort"])
        }
        .to_owned();
        let descriptor = side.then(|| {
            json!({
                "runtime":runtime,"harness":harness,"model":model,"profile":profile,
                "reasoning_effort":effort,"epoch":scope.epoch
            })
        });
        let binding = json!({
            "bot":attempt["bot"],"conversation":{"id":scope.room},
            "subscriptions":attempt["subscriptions"],"principal":attempt["principal"],
            "lane":if scope.native || scope.task { Value::Null } else { attempt["lane"].clone() }
        });
        let fields = settings
            .as_object_mut()
            .context("provider settings missing")?;
        for name in ["thread_id", "require_existing_session", "fork_from"] {
            fields.remove(name);
        }
        fields.insert("reasoning_effort".into(), json!(effort));
        let chat_side = side && !scope.task;
        // A size failure belongs to the conversation. A later fallback hop
        // cannot tell which transcript overflowed. Keep its workspace, but
        // start from the checkpoint and replay until a new thread is accepted.
        let restart_hop = secondary
            && scope.task
            && required.is_empty()
            && attempt["config"]["compact_first"] == true;
        let slot_for = |account: String| {
            digest(json!([
                account,
                side,
                harness,
                attempt["worktree"],
                chat_side.then_some(if job.is_empty() { id.as_str() } else { job })
            ]))
        };
        let job = (side && !job.is_empty() && !scope.disposable).then(|| digest(json!(job)));
        let mut db = database(store)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior = if !scope.disposable && !side {
            legacy::lookup(&tx, store, &scope, settings)?
        } else {
            None
        };
        // A page saves nothing, so its counters have nothing to invalidate.
        // Leave the chat's Clear for the next turn that uses the chat.
        let (clear, reset) = if scope.page {
            (false, false)
        } else {
            observe(&tx, &scope)?
        };
        // A release starts independently. Only an empty room can keep its
        // result. Leave eligible legacy history for the next ordinary turn.
        let preserve_legacy = release && prior.is_some() && !reset;
        let mut persist = !scope.disposable && !preserve_legacy;
        let mut claude_account = None;
        let slot = if persist
            && let Some((session, revision_known)) = shared_claude_session(&binding, settings)
        {
            let shared = slot_for(session);
            let own = slot_for(state::session(&binding, settings));
            // Older synthetic runners stored one slot per plan. Never
            // guess another plan's old slot or replace a shared history.
            if !side
                && scope.fence.unwrap_or_default() == 0
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bindings WHERE slot=?1)
                     AND NOT EXISTS(SELECT 1 FROM bindings WHERE slot=?2)",
                    params![own, shared],
                    |row| row.get::<_, bool>(0),
                )?
            {
                if release {
                    persist = false;
                } else {
                    move_slot(&tx, &own, &shared)?;
                }
            }
            claude_account = Some((own, revision_known));
            shared
        } else if side {
            // Side sessions never retain a process. A source continuation
            // must still match the job's original effort as well as its id.
            slot_for(state::session_with_effort(
                &binding,
                settings,
                &json!(effort),
            ))
        } else {
            let shared_thread = matches!(runtime.as_str(), "antigravity" | "agy" | "codex");
            let slot = if shared_thread {
                // Model and effort select the provider process. The conversation
                // belongs to its original account, harness and workspace.
                let mut shared = settings.clone();
                shared["model"] = Value::Null;
                slot_for(state::session_with_effort(&binding, &shared, &Value::Null))
            } else {
                slot_for(state::session(&binding, settings))
            };
            if persist && (runtime == "pi" || shared_thread) {
                effort_slot(&tx, slot, required, &effort, release, |level| {
                    slot_for(state::session_with_effort(
                        &binding,
                        settings,
                        &json!(level),
                    ))
                })?
            } else {
                slot
            }
        };
        let mut old = Saved::default();
        let mut key = Uuid::new_v4().to_string();
        if !release && let Some(prior) = prior {
            prior.install(&tx, &scope, &slot, &key)?;
        }
        if persist {
            let existing = tx.query_row(
                "SELECT nonce,thread,cursor,interrupted,away,refusal,owner,job FROM bindings WHERE slot=?1",
                [&slot], |row| Ok((row.get::<_, String>(0)?, Saved {
                    prompt: PromptState::default(),
                    thread: row.get(1)?, cursor: row.get(2)?, interrupted: row.get(3)?,
                    away: row.get(4)?, refusal: row.get(5)?, job: row.get(7)?,
                    needs_history: false,
                }, row.get::<_, Option<String>>(6)?))
            ).optional()?;
            if let Some((nonce, record, owner)) = existing {
                if release && (record.thread.is_some() || record.refusal.is_some()) {
                    persist = false;
                } else {
                    ensure!(owner.is_none(), "session is still in use");
                }
                if !release && (!chat_side || !required.is_empty()) {
                    key = nonce;
                    if !restart_hop {
                        old = record;
                    }
                    // The replacement started work but never completed a
                    // turn with the replay. It can resume and still needs it.
                    if old.refusal.as_deref() == Some("needs_history") {
                        old.needs_history = true;
                        old.refusal = None;
                    }
                    if old.thread.is_some() && old.refusal.is_none() {
                        let saved: Option<String> = tx
                            .query_row(
                                "SELECT digests FROM prompts WHERE slot=?1",
                                [&slot],
                                |row| row.get(0),
                            )
                            .optional()?;
                        if let Some(raw) = saved {
                            old.prompt = serde_json::from_str(&raw).unwrap_or_default();
                        }
                    }
                }
            }
        }
        if !required.is_empty()
            && (old.thread.as_deref() != Some(required)
                || old.refusal.is_some()
                || !valid_thread(required)
                || (!source.is_null()
                    && (old.job != job
                        || job.is_none()
                        || source["profile"] != profile
                        || source["epoch"] != json!(scope.epoch))))
        {
            tx.commit()?;
            return Err(LostThread.into());
        }
        // Required continuations name the public thread. Only the provider
        // gets the conversation recorded under that name.
        let logical = acp::resolve(&tx, &runtime, &mut old.thread)?;
        if persist {
            // A Claude thread survives a change of payer. Its worker and
            // synthetic HOME do not. Rotate even on A -> B -> A so a stale
            // worker cannot continue from before B's turn. An activation
            // without a revision gives us no proof of process identity.
            if let Some((account, known)) = &claude_account
                && (!known
                    || !tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM claude_plans WHERE slot=?1 AND account=?2)",
                        params![slot, account],
                        |row| row.get::<_, bool>(0),
                    )?)
            {
                key = Uuid::new_v4().to_string();
            }
            tx.execute(
                "INSERT INTO bindings(slot,room,side,nonce,owner) VALUES(?1,?2,?3,?4,?5)
                ON CONFLICT(slot) DO UPDATE SET owner=excluded.owner,nonce=excluded.nonce",
                params![slot, scope.room, side, key, id],
            )?;
            if let Some((account, _)) = claude_account {
                tx.execute(
                    "INSERT OR REPLACE INTO claude_plans(slot,account) VALUES(?1,?2)",
                    params![slot, account],
                )?;
            }
        }
        tx.commit()?;
        let why = if forked {
            settings["fork_from"] = json!(fork);
            Some("forked")
        } else if release || scope.disposable {
            Some("fresh")
        } else if let Some(reason) = &old.refusal {
            Some(if reason == "not_found" {
                "not_found"
            } else {
                "resume_failed"
            })
        } else if let Some(thread) = &old.thread {
            settings["thread_id"] = json!(thread);
            settings["require_existing_session"] = json!(!required.is_empty());
            None
        } else if side {
            Some("fallback_side")
        } else if !clear && scope.fence.is_some_and(|n| n > 0) {
            Some("not_found")
        } else {
            Some("none_saved")
        };
        Ok(Self {
            key,
            logical,
            keep: persist && !side,
            store: store.clone(),
            id,
            slot: persist.then_some(slot),
            previous: old,
            side,
            chat_side,
            source: descriptor,
            why,
            resume_detail: None,
            job,
            cursor: attempt["message"]["id"].as_str().map(str::to_owned),
            replay: scope.native && !scope.disposable,
            clear,
            model,
            runtime,
            task: scope.task,
            draft: Mutex::default(),
        })
    }

    pub(crate) fn first_session(&self) -> Option<FirstSession> {
        if self.side || self.previous.thread.is_some() {
            return None;
        }
        Some(FirstSession {
            slot: self.slot.clone()?,
            nonce: self.key.clone(),
        })
    }

    pub(crate) fn resumable(&self) -> bool {
        self.slot.is_some() && !self.side
    }

    /// Report continuity of the conversation. Process reuse belongs in timings.
    pub fn session(&self, compacted: bool) -> Value {
        if let Some(reason) = self.why {
            json!({"kind":"new", "why":reason, "detail":self.resume_detail})
        } else {
            json!({"kind":"resumed", "why":compacted.then_some("compacted"), "detail":null})
        }
    }

    pub fn source(&self, confirmed: Option<&str>) -> Option<Value> {
        self.job.as_ref()?;
        self.live_source(confirmed)
    }

    /// The live fallback must fence the primary before the next prompt,
    /// including turns with no durable job binding.
    pub(crate) fn live_source(&self, confirmed: Option<&str>) -> Option<Value> {
        let mut saved = self.source.clone()?;
        let provider = confirmed.filter(|s| valid_thread(s))?;
        saved["thread_id"] = json!(self.thread(Some(provider))?);
        Some(saved)
    }

    pub(crate) fn replace_after_compaction(&mut self, detail: &'static str) {
        self.why = Some("compact_failed");
        self.resume_detail = Some(detail);
        self.previous.prompt = PromptState::default();
        self.previous.thread = None;
    }

    pub fn prompt(&self, attempt: &Value) -> String {
        self.render_prompt(attempt, self.why)
    }

    pub(crate) fn restart_prompt(
        &mut self,
        attempt: &Value,
        reason: providers::ResumeFailure,
    ) -> String {
        self.previous.prompt = PromptState::default();
        let prompt = self.render_prompt(attempt, Some(reason.reason()));
        self.why = Some(reason.reason());
        self.resume_detail = reason.detail();
        prompt
    }

    pub(crate) fn replacement_prompt(&self, attempt: &Value) -> String {
        self.render_prompt(attempt, Some("not_found"))
    }

    fn render_prompt(&self, attempt: &Value, why: Option<&str>) -> String {
        let mut input = attempt.clone();
        let replacement = matches!(why, Some("not_found" | "resume_failed" | "compact_failed"));
        if (self.previous.needs_history
            || (replacement && (self.previous.thread.is_none() || why != self.why)))
            && input["moved_history"].is_array()
        {
            // A handoff pack can contain context after the current request.
            // Only skip its duplicate. Ordinary chat history stops at it.
            let mut moved = input["moved_history"].take();
            if let Some(rows) = moved.as_array_mut() {
                rows.retain(|row| row["id"] != attempt["message"]["id"]);
            }
            input["history"] = moved;
        }
        let after = self.previous.cursor.as_deref().filter(|id| !id.is_empty());
        let pack = !self.clear
            && (self.previous.needs_history
                || (self.side && why.is_some())
                || (self.previous.away && after.is_none())
                || (self.replay && matches!(why, Some("none_saved" | "fresh" | "forked")))
                || (replacement
                    && (after.is_none()
                        || matches!(self.runtime.as_str(), "antigravity" | "agy"))));
        let replay = if pack {
            providers::history(&input, 16_000)
        } else {
            String::new()
        };
        input["after"] = if pack || self.clear || self.slot.is_none() {
            Value::Null
        } else {
            json!(after)
        };
        // Use the selected provider, even when the claim still names the primary.
        input["thread_id"] = json!(self.key);
        input["config"]["runtime"] = json!(self.runtime);
        input["config"]["model"] = json!(self.model);
        input["_task_lane"] = json!(self.task);
        input["_resumed"] = json!(why.is_none());
        input["_replaced"] = json!(replacement);
        input["_side"] = json!(self.side);
        input["_side_ran"] = json!(self.previous.away || self.side);
        input["_after_interrupt"] = json!(self.previous.interrupted);
        let mut tail = Vec::new();
        if self.side {
            tail.push(format!(
                "This fallback turn uses model {}. Check for work in the main session.",
                json!(self.model)
            ));
            if why.is_none() {
                tail.push("This fallback session has resumed. Check changes made elsewhere since your previous turn.".into());
            }
        }
        if self.previous.away && !replacement {
            tail.push(
                "A separate fallback session ran. Review its replies and check what changed."
                    .into(),
            );
        }
        if self.previous.interrupted && !replacement {
            tail.push(
                "Your previous turn was interrupted. Check for partial work before repeating it."
                    .into(),
            );
        }
        if replacement {
            let reason = if why == Some("compact_failed") {
                "The previous session could not be compacted."
            } else if why == Some("not_found") {
                "The prior transcript is unavailable here."
            } else {
                "The provider could not resume the prior transcript."
            };
            let seed = if text(&input["task"]["checkpoint"]).is_empty() {
                "Check the recent conversation including your own replies."
            } else {
                "Start from the latest checkpoint and verify progress in the conversation."
            };
            let read = if input["config"]["stateless"] == true {
                "Read the task chat before acting."
            } else {
                "Read the task chat and memory/ before acting."
            };
            tail.push(format!("New session. {reason} {seed} {read}"));
        }
        let mut draft = self.previous.prompt.clone();
        let prompt = draft.managed(&input, &replay, &tail);
        *self.draft.lock().unwrap() = draft;
        prompt
    }

    pub fn notes(&self) -> Option<Value> {
        self.draft.lock().unwrap().notes.clone()
    }

    pub(crate) fn standing(&self) -> Vec<String> {
        self.draft.lock().unwrap().standing.clone()
    }

    pub(crate) fn is_side(&self) -> bool {
        self.side
    }

    pub fn restore(&self) -> String {
        self.draft.lock().unwrap().restore.clone()
    }

    /// The provider received the omitted sections during compaction.
    pub fn refreshed(&mut self) {
        if let Some(Value::Object(status)) = &mut self.draft.get_mut().unwrap().notes {
            for value in status.values_mut() {
                if *value == "held" {
                    *value = json!("given");
                }
            }
        }
    }

    /// Only a provider with verified context and compaction signals can
    /// opt into a shorter next turn. Unknown context keeps the full prompt.
    pub fn context(&mut self, tokens: u64, compacted: bool) {
        let prompt = self.draft.get_mut().unwrap();
        prompt.context = (!compacted && tokens > 0).then_some(tokens);
        if compacted {
            prompt.forget_lists();
        }
    }

    /// Stage a confirmed ID under this reservation. A later Clear can delete
    /// the reservation even while the provider is still running.
    pub fn stage(&mut self, confirmed: Option<&str>, outcome: &str, error: &Value) -> Result<()> {
        self.stage_with_drain(confirmed, outcome, error, None)
    }

    /// Only a signature error confirmed by the ACP adapter can drop a broken
    /// conversation. Keep a replay marker through failed recovery attempts.
    pub(crate) fn stage_broken_acp(&self) -> Result<()> {
        self.propose(Proposal {
            logical: self.logical.clone(),
            prompt: PromptState::default(),
            discard: self.chat_side,
            thread: None,
            cursor: self.previous.cursor.clone(),
            interrupted: false,
            refusal: Some("resume_failed".into()),
            job: None,
        })
    }

    pub(crate) fn stage_with_drain(
        &mut self,
        confirmed: Option<&str>,
        outcome: &str,
        error: &Value,
        drained_goal: Option<String>,
    ) -> Result<()> {
        if self.slot.is_none() {
            return Ok(());
        }
        let acp = matches!(self.runtime.as_str(), "antigravity" | "agy");
        let refusal = if outcome == "failed" && self.previous.thread.is_some() {
            refusal(text(error), acp)
        } else {
            None
        };
        let Some(thread) = confirmed.or(refusal.and(self.previous.thread.as_deref())) else {
            return Ok(());
        };
        ensure!(valid_thread(thread), "invalid confirmed thread");
        let switched = self.why.is_none() && self.previous.thread.as_deref() != Some(thread);
        if switched {
            self.why = Some("not_found");
        }
        let replay = acp
            && outcome != "completed"
            && (self.previous.needs_history
                || matches!(self.why, Some("resume_failed" | "not_found")));
        let job = self.job.clone().filter(|_| {
            outcome == "interrupted" || (outcome == "failed" && providers::is_limit(text(error)))
        });
        let mut prompt = PromptState::default();
        if !switched && outcome == "completed" {
            prompt = self.draft.get_mut().unwrap().clone();
        } else if !switched && outcome == "interrupted" && self.resumable() {
            // Only a native set witnessed before a safe drain may survive.
            // The interrupted prompt and context are still uncommitted.
            prompt.native_goal = drained_goal;
        }
        self.propose(Proposal {
            logical: self.logical.clone(),
            prompt,
            discard: self.chat_side && job.is_none(),
            thread: Some(thread.to_owned()),
            cursor: if outcome == "completed" {
                self.cursor.clone()
            } else {
                self.previous.cursor.clone()
            },
            interrupted: outcome == "interrupted",
            refusal: refusal
                .or(replay.then_some("needs_history"))
                .map(str::to_owned),
            job,
        })
    }

    fn propose(&self, proposal: Proposal) -> Result<()> {
        let Some(slot) = &self.slot else {
            return Ok(());
        };
        database(&self.store)?.execute(
            "UPDATE bindings SET proposal=?1 WHERE slot=?2 AND owner=?3 AND nonce=?4",
            params![serde_json::to_string(&proposal)?, slot, self.id, self.key],
        )?;
        Ok(())
    }
}

fn refusal(error: &str, acp: bool) -> Option<&'static str> {
    let lower = error.to_ascii_lowercase();
    if !acp
        && (lower.contains("invalid_encrypted_content")
            || (lower.contains("signature")
                && (lower.contains("thinking") || lower.contains("invalid_request"))))
    {
        Some("resume_failed")
    } else if [
        "thread not found",
        "no rollout found",
        "session not found",
        "unknown thread",
        "no such session",
        "no such thread",
        "invalid session identifier",
        "no conversation found",
    ]
    .iter()
    .any(|p| lower.contains(p))
    {
        Some("not_found")
    } else {
        None
    }
}

/// Commit all providers of one attempt atomically. Losing a lease leaves
/// the old thread with a warning. A repeated receipt finds no owners.
pub fn settle(store: &Store, id: &str, accepted: bool) -> Result<()> {
    finish(store, id, accepted.then_some(Receipt::Live))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Receipt {
    Live,
    Replayed,
}

pub(crate) fn finish(store: &Store, id: &str, receipt: Option<Receipt>) -> Result<()> {
    segment(id)?;
    let mut db = database(store)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = {
        let mut q = tx
            .prepare("SELECT slot,room,side,proposal FROM bindings WHERE owner=?1 ORDER BY side")?;
        q.query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    for (slot, room, side, proposal) in rows {
        if let (Some(raw), Some(receipt)) = (proposal, receipt) {
            let next: Proposal = serde_json::from_str(&raw)?;
            let binding = acp::keep(&tx, &next)?;
            let replacement = next.refusal.as_ref().map(|_| Uuid::new_v4().to_string());
            // Replaying the outbox confirms the stored result and session
            // identity. Only a live receipt advances the room's read cursor.
            tx.execute(
                "UPDATE bindings SET owner=NULL,proposal=NULL,thread=?1,
                 cursor=CASE WHEN ?8 THEN ?2 ELSE cursor END,
                 interrupted=?3,away=0,refusal=?4,nonce=coalesce(?5,nonce),job=?6 WHERE slot=?7",
                params![
                    binding,
                    next.cursor,
                    next.interrupted,
                    next.refusal,
                    replacement,
                    next.job,
                    slot,
                    receipt == Receipt::Live
                ],
            )?;
            if side {
                tx.execute(
                    "UPDATE bindings SET away=1 WHERE room=?1 AND side=0",
                    [&room],
                )?;
            }
            if next.discard {
                tx.execute("DELETE FROM bindings WHERE slot=?1", [&slot])?;
            } else {
                tx.execute(
                    "INSERT OR REPLACE INTO prompts(slot,digests) VALUES(?1,?2)",
                    params![slot, serde_json::to_string(&next.prompt)?],
                )?;
            }
        } else {
            tx.execute(
                "DELETE FROM bindings WHERE slot=?1 AND thread IS NULL AND refusal IS NULL",
                [&slot],
            )?;
            tx.execute(
                "UPDATE bindings SET owner=NULL,proposal=NULL,interrupted=1 WHERE slot=?1",
                [&slot],
            )?;
        }
    }
    acp::sweep(&tx)?;
    tx.commit()?;
    Ok(())
}

/// On startup leave pending completions for delivery recovery. Release
/// abandoned reservations only. Active threads do not expire by age or size.
pub fn prune(store: &Store) -> Result<()> {
    let ids = {
        let db = database(store)?;
        let mut q = db.prepare("SELECT DISTINCT owner FROM bindings WHERE owner IS NOT NULL")?;
        q.query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
    };
    for id in ids {
        let pending = store.pending(&id)?;
        // The provider can finish before its completion replaces the initial
        // restart marker. Do not commit a cursor for an unreported result.
        if !pending.exists()
            || state::read::<Value>(&pending)?["error"] == "runner restarted during turn"
        {
            settle(store, &id, false)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn claude_plan_changes_rotate_home_but_keep_the_writer_lane() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let mut prior = None;
        for (id, payer) in [("seed", "a"), ("switch", "b"), ("again", "a")] {
            let turn = json!({"id":id,"bot":"ops","lane":"main","conversation":{"id":"room"},
                "message":{"id":id},"subscriptions":[{"runtime":"claude","id":payer,"revision":1}],
                "config":{"runtime":"claude","model":"fixture"}});
            let mut settings = turn["config"].clone();
            settings["subscription"] = json!(payer);
            settings["source"] = json!("subscription");
            let mut plan = Plan::open(&store, &turn, &mut settings, false)?;
            if let Some((lane, home)) = prior {
                assert_eq!(plan.writer_lane(), lane);
                assert_ne!(plan.key, home);
                assert_eq!(settings["thread_id"], "thread");
            }
            prior = Some((plan.writer_lane().to_owned(), plan.key.clone()));
            plan.stage(Some("thread"), "completed", &Value::Null)?;
            settle(&store, id, true)?;
        }
        Ok(())
    }

    #[test]
    fn a_rejected_drain_cannot_commit_a_new_goal_receipt_or_cursor() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let open = |id: &str| {
            let turn = json!({"id":id,"bot":"test","conversation":{"id":"c"},
                "message":{"id":id},"config":{"session":"task","runtime":"codex","model":"synthetic"}});
            let mut settings = turn["config"].clone();
            Plan::open(&store, &turn, &mut settings, false)
        };
        let mut prior = open("prior")?;
        prior.set_native_goal(Some("prior-receipt".into()));
        prior.stage(Some("thread"), "completed", &Value::Null)?;
        settle(&store, "prior", true)?;

        let mut rejected = open("rejected")?;
        rejected.stage_with_drain(
            Some("thread"),
            "interrupted",
            &Value::Null,
            Some("next-receipt".into()),
        )?;
        settle(&store, "rejected", false)?;
        let mut resumed = open("resumed")?;
        assert_eq!(resumed.native_goal(), Some("prior-receipt"));
        assert_eq!(resumed.previous.cursor.as_deref(), Some("prior"));
        assert!(resumed.previous.interrupted);
        resumed.stage_with_drain(
            Some("replacement"),
            "interrupted",
            &Value::Null,
            Some("next-receipt".into()),
        )?;
        settle(&store, "resumed", true)?;
        let next = open("later")?;
        assert_eq!(next.previous.thread.as_deref(), Some("replacement"));
        assert!(next.native_goal().is_none());
        Ok(())
    }

    #[test]
    fn a_stale_confirmation_cannot_reclaim_a_cleared_primary() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let open = |id: &str, epoch: i64| {
            let turn = json!({"id":id,"bot":"test","session_epoch":epoch,
                "conversation":{"id":"c"},"config":{"session":"task","runtime":"codex","model":"synthetic"}});
            let mut settings = turn["config"].clone();
            Plan::open(&store, &turn, &mut settings, false)
        };
        let first = open("old", 1)?.first_session().unwrap();
        let after = open("new", 2)?.first_session().unwrap();
        first.remember(&store, "old", "obsolete")?;
        after.remember(&store, "new", "current")?;
        settle(&store, "old", false)?;
        settle(&store, "new", false)?;
        let next = open("later", 2)?;
        assert_eq!(next.previous.thread.as_deref(), Some("current"));
        assert!(next.previous.interrupted);
        assert!(next.previous.cursor.is_none());
        assert!(next.first_session().is_none());
        Ok(())
    }
}
