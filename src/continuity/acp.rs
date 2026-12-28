//! An Antigravity conversation has two names. The hub and the binding keep one
//! logical thread for its whole life. The agent names its own conversation and
//! can replace it. Only this module relates the two.
//!
//! A binding saved before this table existed has no row here. Its thread is
//! then also the provider's id, and it stays the logical name from then on.
use super::{Plan, Proposal, Store, database, valid_thread};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(super) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS acp_conversations(
    thread TEXT PRIMARY KEY, conversation TEXT);";

fn runs(runtime: &str) -> bool {
    matches!(runtime, "antigravity" | "agy")
}

/// Replace a binding's logical thread with the provider conversation to
/// resume, and return the logical thread. A row without a conversation means
/// that the last one was let go, so there is nothing to resume.
pub(super) fn resolve(
    db: &Connection,
    runtime: &str,
    thread: &mut Option<String>,
) -> Result<Option<String>> {
    if !runs(runtime) {
        return Ok(None);
    }
    let Some(logical) = thread.as_deref() else {
        return Ok(None);
    };
    let saved: Option<Option<String>> = db
        .query_row(
            "SELECT conversation FROM acp_conversations WHERE thread=?1",
            [logical],
            |row| row.get(0),
        )
        .optional()?;
    let Some(conversation) = saved else {
        return Ok(None);
    };
    Ok(std::mem::replace(thread, conversation))
}

/// Save an accepted proposal's conversation and return the thread for its
/// binding. The caller writes both in one transaction.
pub(super) fn keep(db: &Connection, next: &Proposal) -> Result<Option<String>> {
    let Some(logical) = &next.logical else {
        return Ok(next.thread.clone());
    };
    db.execute(
        "INSERT OR REPLACE INTO acp_conversations(thread,conversation) VALUES(?1,?2)",
        params![logical, next.thread],
    )?;
    Ok(Some(logical.clone()))
}

/// A Clear or a finished side session removes only its binding.
pub(super) fn sweep(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM acp_conversations WHERE thread NOT IN
           (SELECT thread FROM bindings WHERE thread IS NOT NULL)",
        [],
    )?;
    Ok(())
}

/// The provider can advance independently of the hub completion cursor.
/// The nonce prevents a delayed frame from reviving a cleared binding.
pub(crate) struct Pairing {
    slot: String,
    nonce: String,
    logical: String,
    saved: Option<String>,
}

impl Pairing {
    pub(crate) fn observe(&mut self, store: &Store, owner: &str, conversation: &str) -> Result<()> {
        if self.saved.as_deref() == Some(conversation) {
            return Ok(());
        }
        anyhow::ensure!(valid_thread(conversation), "invalid ACP conversation");
        let mut db = database(store)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE bindings SET thread=?1 WHERE slot=?2 AND nonce=?3 AND owner=?4
             AND proposal IS NULL AND (thread IS NULL OR thread=?1)",
            params![self.logical, self.slot, self.nonce, owner],
        )?;
        if changed == 1 {
            tx.execute(
                "INSERT OR REPLACE INTO acp_conversations(thread,conversation) VALUES(?1,?2)",
                params![self.logical, conversation],
            )?;
        }
        tx.commit()?;
        self.saved = Some(conversation.to_owned());
        Ok(())
    }
}

impl Plan {
    pub(crate) fn pairing(&self) -> Option<Pairing> {
        Some(Pairing {
            logical: self.logical.clone()?,
            slot: self.slot.clone()?,
            nonce: self.key.clone(),
            saved: self.previous.thread.clone(),
        })
    }

    /// Name the logical thread before a managed Antigravity process starts.
    /// Other providers keep using their own session id.
    pub(crate) fn assign_thread(&mut self) {
        if runs(&self.runtime) && self.logical.is_none() {
            self.logical = Some(
                self.previous
                    .thread
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
            );
        }
    }

    /// The thread to show the hub for this provider session.
    pub(crate) fn thread<'a>(&'a self, provider: Option<&'a str>) -> Option<&'a str> {
        self.logical.as_deref().or(provider)
    }

    /// The hub's thread survives a replaced conversation, so there is never a
    /// later identity to confirm.
    pub(crate) fn keeps_thread(&self) -> bool {
        self.logical.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LostThread, apply_source, database, settle};
    use super::*;
    use crate::state::Store;
    use serde_json::{Value, json};

    fn turn(id: &str) -> Value {
        json!({"id":id,"job_id":"job","bot":"test","conversation":{"id":"c"},
            "message":{"id":id,"body":"hello"},
            "config":{"session":"task","runtime":"antigravity","harness":"antigravity",
                "model":"demo","profile":"","reasoning_effort":"high"}})
    }

    fn open(store: &Store, turn: &Value, side: bool) -> Result<(Plan, Value)> {
        let mut settings = turn["config"].clone();
        let mut plan = Plan::open(store, turn, &mut settings, side)?;
        plan.assign_thread();
        Ok((plan, settings))
    }

    fn logical(plan: &Plan) -> String {
        plan.thread(None).unwrap().to_owned()
    }

    /// Finish a turn in `conversation` and return its logical thread.
    fn finish(store: &Store, id: &str, conversation: &str, outcome: &str) -> Result<String> {
        let (mut plan, _) = open(store, &turn(id), false)?;
        plan.stage(Some(conversation), outcome, &Value::Null)?;
        settle(store, id, true)?;
        Ok(logical(&plan))
    }

    fn rows(store: &Store) -> Result<Vec<(String, Option<String>)>> {
        Ok(database(store)?
            .prepare("SELECT thread,conversation FROM acp_conversations")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    #[test]
    fn a_delayed_confirmation_cannot_replace_a_new_owners_pairing() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let original = finish(&store, "first", "one", "completed")?;
        let (lost, _) = open(&store, &turn("lost"), false)?;
        let mut delayed = lost.pairing().unwrap();
        settle(&store, "lost", false)?;
        let (next, _) = open(&store, &turn("next"), false)?;
        next.pairing().unwrap().observe(&store, "next", "two")?;
        delayed.observe(&store, "lost", "stale")?;
        assert_eq!(rows(&store)?, [(original, Some("two".to_owned()))]);
        Ok(())
    }

    #[test]
    fn a_replacement_changes_the_conversation_and_never_the_thread() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let thread = finish(&store, "first", "one", "completed")?;
        Uuid::parse_str(&thread)?;

        let (mut moved, settings) = open(&store, &turn("moved"), false)?;
        assert_eq!(settings["thread_id"], "one");
        assert_eq!(moved.thread(Some("two")), Some(thread.as_str()));
        moved.stage(Some("two"), "interrupted", &Value::Null)?;
        assert_eq!(moved.session(false)["why"], "not_found");
        settle(&store, "moved", true)?;

        let mut required = turn("required");
        required["continue_thread"] = json!("two");
        assert!(matches!(open(&store, &required, false), Err(e) if e.is::<LostThread>()));
        required["continue_thread"] = json!(thread);
        let (next, settings) = open(&store, &required, false)?;
        assert_eq!(settings["thread_id"], "two");
        assert_eq!(logical(&next), thread);
        assert!(next.previous.needs_history);
        assert_eq!(rows(&store)?, [(thread, Some("two".to_owned()))]);
        Ok(())
    }

    #[test]
    fn a_broken_conversation_is_let_go_and_its_thread_is_kept() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let thread = finish(&store, "first", "one", "completed")?;
        let (broken, _) = open(&store, &turn("broken"), false)?;
        broken.stage_broken_acp()?;
        settle(&store, "broken", true)?;
        assert_eq!(rows(&store)?, [(thread.clone(), None)]);

        let mut required = turn("required");
        required["continue_thread"] = json!(thread);
        assert!(matches!(open(&store, &required, false), Err(e) if e.is::<LostThread>()));
        // A refusal before any work leaves the same thread to try again.
        for id in ["refused", "retry"] {
            let (mut plan, settings) = open(&store, &turn(id), false)?;
            assert!(settings["thread_id"].is_null());
            assert_eq!(logical(&plan), thread);
            assert_eq!(plan.session(false)["why"], "resume_failed");
            let worked = (id == "retry").then_some("two");
            let outcome = if worked.is_some() {
                "completed"
            } else {
                "failed"
            };
            plan.stage(worked, outcome, &json!("no"))?;
            settle(&store, id, true)?;
        }
        let (next, settings) = open(&store, &turn("next"), false)?;
        assert_eq!(settings["thread_id"], "two");
        assert_eq!(logical(&next), thread);
        assert!(!next.previous.needs_history);
        Ok(())
    }

    #[test]
    fn a_binding_from_before_the_split_keeps_the_thread_the_hub_knows() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let first = turn("first");
        let mut old = Plan::open(&store, &first, &mut first["config"].clone(), false)?;
        old.stage(Some("old"), "completed", &Value::Null)?;
        settle(&store, "first", true)?;
        assert!(rows(&store)?.is_empty());

        assert_eq!(finish(&store, "moved", "new", "completed")?, "old");
        let mut required = turn("required");
        required["continue_thread"] = json!("old");
        let (next, settings) = open(&store, &required, false)?;
        assert_eq!(settings["thread_id"], "new");
        assert_eq!(logical(&next), "old");
        Ok(())
    }

    #[test]
    fn a_rejected_completion_or_clear_leaves_no_stray_conversation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let (mut lost, _) = open(&store, &turn("lost"), false)?;
        lost.stage(Some("lost"), "completed", &Value::Null)?;
        settle(&store, "lost", false)?;
        assert!(rows(&store)?.is_empty());

        let thread = finish(&store, "first", "one", "completed")?;
        assert_ne!(thread, logical(&lost));
        let (mut rejected, _) = open(&store, &turn("rejected"), false)?;
        rejected.stage(Some("two"), "completed", &Value::Null)?;
        settle(&store, "rejected", false)?;
        assert_eq!(rows(&store)?, [(thread.clone(), Some("one".to_owned()))]);

        let mut clear = turn("clear");
        clear["session_epoch"] = json!(1);
        let (mut plan, settings) = open(&store, &clear, false)?;
        assert!(settings["thread_id"].is_null());
        assert_ne!(logical(&plan), thread);
        plan.stage(Some("three"), "completed", &Value::Null)?;
        settle(&store, "clear", true)?;
        assert_eq!(rows(&store)?, [(logical(&plan), Some("three".to_owned()))]);
        Ok(())
    }

    #[test]
    fn a_fallback_is_offered_and_continued_by_its_thread() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        let (mut side, _) = open(&store, &turn("side"), true)?;
        let thread = logical(&side);
        assert!(side.live_source(None).is_none());
        let source = side.source(Some("one")).unwrap();
        assert_eq!(source["thread_id"], json!(thread));
        side.stage(Some("one"), "failed", &json!("usage limit reached"))?;
        settle(&store, "side", true)?;

        let mut next = turn("next");
        next["source_continuation"] = source;
        apply_source(&mut next)?;
        let (plan, settings) = open(&store, &next, false)?;
        assert_eq!(settings["thread_id"], "one");
        assert_eq!(settings["require_existing_session"], true);
        assert_eq!(logical(&plan), thread);
        Ok(())
    }
}
