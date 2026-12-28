//! Durable provider bindings for the synthetic runner. Only identifiers and
//! disposition flags go in this database. The delivery journal owns replies.
use crate::{
    hub::segment,
    providers, services,
    state::{self, Store},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{error::Error, fmt};
use uuid::Uuid;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn digest(v: Value) -> String {
    format!("{:x}", Sha256::digest(v.to_string()))
}

fn valid_thread(id: &str) -> bool {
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
    epoch: Option<(String, i64)>,
    fence: Option<i64>,
    disposable: bool,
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
    let task = task_id.is_some() && (!shared || restricted);
    let by_room = cfg["session"] == "task" || (cfg["session"].is_null() && a["bot"] == "botops");
    let key = if task {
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
        Some((id.to_owned(), a["session_epoch"].as_i64()?))
    });
    let disposable = text(&a["lane"]).starts_with("entity:")
        || a["make_page"]["task"].is_object()
        || (cfg["stateless"] == true && task_id.is_none())
        || !text(&a["message"]["refs"]["live_meeting"]["voice_call"]).is_empty();
    Scope {
        room: digest(json!([a["bot"], a["principal"], key, c["owner_actor"]])),
        epoch,
        fence: a["session_fence"].as_i64(),
        disposable,
        task,
        native: matches!(text(&key[0]), "root" | "public"),
    }
}

fn database(store: &Store) -> Result<Connection> {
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
        "CREATE TABLE IF NOT EXISTS rooms(room TEXT PRIMARY KEY, epoch INTEGER, fence INTEGER);
         CREATE TABLE IF NOT EXISTS bindings(
           slot TEXT PRIMARY KEY, room TEXT NOT NULL, side INTEGER NOT NULL, nonce TEXT NOT NULL,
           owner TEXT, thread TEXT, cursor TEXT, interrupted INTEGER DEFAULT 0,
           away INTEGER DEFAULT 0, refusal TEXT, proposal TEXT, job TEXT);
         CREATE INDEX IF NOT EXISTS by_room ON bindings(room);
         CREATE INDEX IF NOT EXISTS by_attempt ON bindings(owner);",
    )?;
    Ok(db)
}

// Observe an explicit Clear before launching anything. A claim from an older
// hub that lacks one counter must not undo a fence learned from a newer hub.
fn observe(db: &Connection, scope: &Scope) -> Result<bool> {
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
    let clear = next.is_some_and(|n| n != epoch.unwrap_or_default());
    if clear || scope.fence.is_some_and(|n| n != fence.unwrap_or_default()) {
        db.execute("DELETE FROM bindings WHERE room=?1", [room])?;
    }
    db.execute(
        "INSERT OR REPLACE INTO rooms VALUES(?1,?2,?3)",
        params![room, next.or(epoch), scope.fence.or(fence)],
    )?;
    Ok(clear)
}

#[derive(Default)]
struct Saved {
    job: Option<String>,
    thread: Option<String>,
    cursor: Option<String>,
    interrupted: bool,
    away: bool,
    refusal: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Proposal {
    discard: bool,
    job: Option<String>,
    thread: String,
    cursor: Option<String>,
    interrupted: bool,
    refusal: Option<String>,
}

pub struct Plan {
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
    cursor: Option<String>,
    replay: bool,
    clear: bool,
    model: String,
}

impl Plan {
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
            || (scope.task && attempt["config"]["task_model_fallback"] == true);
        let fork = text(&attempt["fork_thread"]);
        let once = scope.disposable || attempt["fresh_session"] == true || !fork.is_empty();
        let job = text(&attempt["job_id"]);
        let model = text(&settings["model"]).to_owned();
        let runtime = text(&settings["runtime"]).to_owned();
        let harness = settings["harness"].as_str().unwrap_or(&runtime).to_owned();
        let profile = text(&settings["profile"]).to_owned();
        let effort = text(&settings["reasoning_effort"]).to_owned();
        let descriptor = (side && !job.is_empty() && !once).then(|| {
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
        let account = state::session(&binding, settings);
        let chat_side = side && !scope.task;
        let slot = digest(json!([
            account,
            side,
            harness,
            attempt["worktree"],
            chat_side.then_some(if job.is_empty() { id.as_str() } else { job })
        ]));
        let job = descriptor.as_ref().map(|_| digest(json!(job)));
        let mut db = database(store)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let clear = observe(&tx, &scope)?;
        let persist = !once;
        let mut old = Saved::default();
        let mut key = Uuid::new_v4().to_string();
        if persist {
            let existing = tx.query_row(
                "SELECT nonce,thread,cursor,interrupted,away,refusal,owner,job FROM bindings WHERE slot=?1",
                [&slot], |row| Ok((row.get::<_, String>(0)?, Saved {
                    thread: row.get(1)?, cursor: row.get(2)?, interrupted: row.get(3)?,
                    away: row.get(4)?, refusal: row.get(5)?, job: row.get(7)?,
                }, row.get::<_, Option<String>>(6)?))
            ).optional()?;
            if let Some((nonce, record, owner)) = existing {
                ensure!(owner.is_none(), "session is still in use");
                if !side || scope.task || !required.is_empty() {
                    key = nonce;
                    old = record;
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
        if persist {
            tx.execute(
                "INSERT INTO bindings(slot,room,side,nonce,owner) VALUES(?1,?2,?3,?4,?5)
                ON CONFLICT(slot) DO UPDATE SET owner=excluded.owner,nonce=excluded.nonce",
                params![slot, scope.room, side, key, id],
            )?;
        }
        tx.commit()?;
        let why = if once {
            if !scope.disposable
                && !secondary
                && !fork.is_empty()
                && matches!(runtime.as_str(), "codex" | "claude" | "claude-code")
            {
                ensure!(valid_thread(fork), "invalid fork identifier");
                settings["fork_from"] = json!(fork);
                Some("forked")
            } else {
                Some("fresh")
            }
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
            keep: persist && !side,
            store: store.clone(),
            id,
            slot: persist.then_some(slot),
            previous: old,
            side,
            chat_side,
            source: descriptor,
            why,
            job,
            cursor: attempt["message"]["id"].as_str().map(str::to_owned),
            replay: scope.native && !scope.disposable,
            clear,
            model,
        })
    }

    pub(crate) fn resumable(&self) -> bool {
        self.slot.is_some() && !self.side
    }

    pub fn session(&self, reused: bool) -> Value {
        let kind = if self.why.is_some() {
            "new"
        } else if reused {
            "kept"
        } else {
            "resumed"
        };
        json!({"kind":kind, "why":self.why, "detail":Value::Null})
    }

    pub fn source(&self, confirmed: Option<&str>) -> Option<Value> {
        let mut saved = self.source.clone()?;
        saved["thread_id"] = json!(confirmed.filter(|s| valid_thread(s))?);
        Some(saved)
    }

    pub fn prompt(&self, attempt: &Value) -> String {
        let raw = attempt["message"]["body"]
            .as_str()
            .unwrap_or_else(|| text(&attempt["prompt"]));
        if matches!(
            raw.split_whitespace().next(),
            Some("/compact" | "/goal" | "/review")
        ) {
            return raw.to_owned();
        }
        let mut input = attempt.clone();
        let replacement = matches!(self.why, Some("not_found" | "resume_failed"));
        let moved =
            replacement && self.previous.thread.is_none() && input["moved_history"].is_array();
        if moved {
            input["history"] = input["moved_history"].clone();
        }
        // A hub page can already include later messages. Neither rendering
        // path may treat a later message as context for this turn.
        let history = input["history"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let end = history
            .iter()
            .position(|m| m["id"] == attempt["message"]["id"])
            .unwrap_or(history.len());
        let pack = !self.clear
            && (self.side
                || (self.previous.away && self.previous.cursor.is_none())
                || (self.replay && self.why == Some("none_saved"))
                || (replacement && self.previous.cursor.is_none()));
        let after = self.previous.cursor.as_deref();
        let mut prompt = if pack {
            input["history"] = json!(&history[..end]);
            providers::history(&input, 16_000)
        } else {
            input["history"] = if after.is_some() && !self.clear && self.slot.is_some() {
                json!(&history[..end])
            } else {
                json!([])
            };
            String::new()
        };
        input["after"] = if pack { Value::Null } else { json!(after) };
        input["_replaced"] = json!(replacement);
        input["_side_ran"] = json!(self.previous.away || self.side);
        if self.side {
            prompt.push_str(&format!(
                "This fallback turn uses model {}. Check for work in the main session.\n",
                json!(self.model)
            ));
        }
        if self.previous.away {
            prompt.push_str(
                "A separate fallback session ran. Review its replies and check what changed.\n",
            );
        }
        if self.previous.interrupted {
            prompt.push_str(
                "Your previous turn was interrupted. Check for partial work before repeating it.\n",
            );
        }
        if replacement {
            prompt.push_str("The prior transcript is unavailable. Review the task and recent conversation before acting.\n");
        }
        prompt.push_str(&services::prompt(&input));
        prompt
    }

    /// Stage a confirmed ID under this reservation. A later Clear can delete
    /// the reservation even while the provider is still running.
    pub fn stage(&mut self, confirmed: Option<&str>, outcome: &str, error: &Value) -> Result<()> {
        let Some(slot) = &self.slot else {
            return Ok(());
        };
        let refusal = if outcome == "failed" && self.previous.thread.is_some() {
            refusal(text(error))
        } else {
            None
        };
        let Some(thread) = confirmed.or(refusal.and(self.previous.thread.as_deref())) else {
            return Ok(());
        };
        ensure!(valid_thread(thread), "invalid confirmed thread");
        if self.why.is_none() && self.previous.thread.as_deref() != Some(thread) {
            self.why = Some("not_found");
        }
        let job = self.job.clone().filter(|_| {
            outcome == "interrupted" || (outcome == "failed" && providers::is_limit(text(error)))
        });
        let proposal = Proposal {
            discard: self.chat_side && job.is_none(),
            thread: thread.to_owned(),
            cursor: if outcome == "completed" {
                self.cursor.clone()
            } else {
                self.previous.cursor.clone()
            },
            interrupted: outcome == "interrupted",
            refusal: refusal.map(str::to_owned),
            job,
        };
        database(&self.store)?.execute(
            "UPDATE bindings SET proposal=?1 WHERE slot=?2 AND owner=?3 AND nonce=?4",
            params![serde_json::to_string(&proposal)?, slot, self.id, self.key],
        )?;
        Ok(())
    }
}

fn refusal(error: &str) -> Option<&'static str> {
    let lower = error.to_ascii_lowercase();
    if lower.contains("invalid_encrypted_content")
        || (lower.contains("signature")
            && (lower.contains("thinking") || lower.contains("invalid_request")))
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

/// Commit all providers of one attempt atomically after the hub accepts its
/// completion. Losing a lease leaves the old thread with a warning. Replaying
/// a completion after a crash finds no owners and changes nothing.
pub fn settle(store: &Store, id: &str, accepted: bool) -> Result<()> {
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
        if let Some(raw) = proposal.filter(|_| accepted) {
            let next: Proposal = serde_json::from_str(&raw)?;
            let replacement = next.refusal.as_ref().map(|_| Uuid::new_v4().to_string());
            tx.execute(
                "UPDATE bindings SET owner=NULL,proposal=NULL,thread=?1,cursor=?2,
                 interrupted=?3,away=0,refusal=?4,nonce=coalesce(?5,nonce),job=?6 WHERE slot=?7",
                params![
                    next.thread,
                    next.cursor,
                    next.interrupted,
                    next.refusal,
                    replacement,
                    next.job,
                    slot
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
            }
        } else {
            tx.execute(
                "DELETE FROM bindings WHERE slot=?1 AND thread IS NULL",
                [&slot],
            )?;
            tx.execute(
                "UPDATE bindings SET owner=NULL,proposal=NULL,interrupted=1 WHERE slot=?1",
                [&slot],
            )?;
        }
    }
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
