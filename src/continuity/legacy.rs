//! Read an unbound primary session from the shared synthetic state. The old
//! three-column key lacks the new slot's model, lane and login dimensions.
//! Give it to at most one slot, even across retries, Clears and restarts.
use super::{Saved, Scope, digest, segment, text, valid_thread};
use crate::{shared, state::Store};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};

pub(super) struct Keys {
    bot: String,
    current: String,
    earlier: Option<String>,
    epoch_id: String,
}

impl Keys {
    pub(super) fn for_room(a: &Value, key: &Value) -> Option<Self> {
        let bot = segment(text(&a["bot"])).ok()?.to_owned();
        let c = &a["conversation"];
        if !a["principal"].is_null()
            || !c["owner_actor"].is_null()
            || c["scope"] == "personal"
            || !a["worktree"].is_null()
            || (!a["subscriptions"].is_null()
                && !a["subscriptions"].as_array().is_some_and(Vec::is_empty))
        {
            return None;
        }
        let mut earlier = None;
        let current = match text(&key[0]) {
            "bot" => "bot".to_owned(),
            "public" => "public".to_owned(),
            "task" => format!("task:{}", segment(text(&key[1])).ok()?),
            "conversation" if c["audience_class"] != "private" => {
                format!("conversation:{}", segment(text(&key[1])).ok()?)
            }
            "root" => {
                let root = segment(text(&key[1])).ok()?;
                let audience = if key[2] == true { "private" } else { "public" };
                earlier = Some(format!("conversation:{root}"));
                format!("root:{root}:{audience}")
            }
            _ => return None,
        };
        let epoch_id = if matches!(current.as_str(), "bot" | "public") {
            ""
        } else if text(&c["root_id"]).is_empty() {
            text(&c["id"])
        } else {
            text(&c["root_id"])
        };
        Some(Self {
            bot,
            current,
            earlier,
            epoch_id: epoch_id.to_owned(),
        })
    }

    fn marker(&self, name: &str, runtime: &str) -> String {
        digest(json!([self.bot, name, runtime]))
    }

    fn used(&self, db: &Connection, name: &str, runtime: &str) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM legacy_consumed WHERE binding IN (?1,?2))",
            params![self.marker(name, runtime), self.marker(name, "")],
            |row| row.get(0),
        )?)
    }

    // An empty runtime closes discovery for every provider after a Clear.
    pub(super) fn consume(&self, db: &Connection, runtime: &str) -> Result<()> {
        for name in std::iter::once(&self.current).chain(&self.earlier) {
            db.execute(
                "INSERT OR IGNORE INTO legacy_consumed VALUES(?1)",
                [self.marker(name, runtime)],
            )?;
        }
        Ok(())
    }
}

pub(super) struct Candidate {
    runtime: String,
    saved: Saved,
}

impl Candidate {
    pub(super) fn install(
        self,
        db: &Connection,
        scope: &Scope,
        slot: &str,
        nonce: &str,
    ) -> Result<()> {
        let Some(keys) = &scope.legacy else {
            return Ok(());
        };
        // observe() may have invalidated this snapshot since lookup().
        if keys.used(db, &keys.current, &self.runtime)? {
            return Ok(());
        }
        keys.consume(db, &self.runtime)?;
        let prior = self.saved;
        db.execute(
            "INSERT INTO bindings(slot,room,side,nonce,thread,cursor,interrupted,away,refusal)
             VALUES(?1,?2,0,?3,?4,?5,?6,?7,?8) ON CONFLICT(slot) DO NOTHING",
            params![
                slot,
                scope.room,
                nonce,
                prior.thread,
                prior.cursor,
                prior.interrupted,
                prior.away,
                prior.refusal
            ],
        )?;
        Ok(())
    }
}

pub(super) fn lookup(
    db: &Connection,
    store: &Store,
    scope: &Scope,
    settings: &Value,
) -> Result<Option<Candidate>> {
    let Some(keys) = &scope.legacy else {
        return Ok(None);
    };
    let runtime = text(&settings["runtime"]);
    if segment(runtime).is_err()
        || !(settings["profile"].is_null() || settings["profile"] == "")
        || !settings["subscription"].is_null()
        || !(settings["source"].is_null() || settings["source"] == "synthetic")
        || !(settings["harness"].is_null() || settings["harness"] == runtime)
        || keys.used(db, &keys.current, runtime)?
    {
        return Ok(None);
    }
    let path = shared::checked_path(&store.0)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    let mut shared = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    shared.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    let read = shared.transaction()?;
    let counter = |name: &str, id: &str| {
        read.query_row(
            "SELECT epoch FROM session_epochs WHERE bot=?1 AND conversation_id=?2 AND session=?3",
            params![keys.bot, id, name],
            |row| row.get::<_, i64>(0),
        )
        .optional()
    };
    let id = scope.epoch.as_ref().map_or(&keys.epoch_id, |(id, _)| id);
    let epoch = |name: &str| counter(name, id);
    let fence = counter(&keys.current, "\0computer")?;
    let current = epoch(&keys.current)?;
    let mut previous = None;
    for name in std::iter::once(&keys.current).chain(&keys.earlier) {
        let older = name != &keys.current;
        if older && keys.used(db, name, runtime)? {
            break;
        }
        let thread = read
            .query_row(
                "SELECT thread FROM sessions WHERE bot=?1 AND conversation=?2 AND runtime=?3",
                params![keys.bot, name, runtime],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let Some(thread) = thread else {
            continue;
        };
        let old_epoch = epoch(name)?;
        if !valid_thread(&thread)
            || (older
                && (scope.fence.unwrap_or_default() != 0
                    || fence.unwrap_or_default() != 0
                    || counter(name, "\0computer")?.unwrap_or_default() != 0
                    || current.is_some_and(|n| n != old_epoch.unwrap_or_default())))
        {
            break;
        }
        previous = Some((thread, old_epoch));
        break;
    }
    let saved_epoch = current.or_else(|| previous.as_ref().and_then(|(_, epoch)| *epoch));
    // Only initialize an unseen room. Local counters always take precedence.
    let inserted = db.execute(
        "INSERT OR IGNORE INTO rooms(room,epoch,fence) VALUES(?1,?2,?3)",
        params![scope.room, saved_epoch, fence],
    )?;
    let Some((thread, _)) = previous else {
        keys.consume(db, runtime)?;
        return Ok(None);
    };
    if inserted == 0 {
        // A previous version may have tracked resets before it understood
        // these shared bindings. Never undo a reset on a counterless claim.
        let stale = db.query_row(
            "SELECT coalesce(epoch,0)<>coalesce(?2,0) OR coalesce(fence,0)<>coalesce(?3,0)
             FROM rooms WHERE room=?1",
            params![scope.room, saved_epoch, fence],
            |row| row.get::<_, bool>(0),
        )?;
        if stale {
            keys.consume(db, runtime)?;
            return Ok(None);
        }
    }
    let flag = |prefix: &str| {
        read.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_repo_rules WHERE thread=?1 AND digest='1')",
            [format!("{prefix}:{thread}")],
            |row| row.get::<_, bool>(0),
        )
    };
    let saved = Saved {
        cursor: read
            .query_row(
                "SELECT message FROM session_cursors WHERE thread=?1",
                [&thread],
                |row| row.get(0),
            )
            .optional()?,
        interrupted: flag("interrupted")?,
        away: flag("side")?,
        refusal: flag("refused")?.then(|| "resume_failed".to_owned()),
        thread: Some(thread),
        ..Saved::default()
    };
    Ok(Some(Candidate {
        runtime: runtime.to_owned(),
        saved,
    }))
}
