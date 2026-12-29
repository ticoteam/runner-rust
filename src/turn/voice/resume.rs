//! Unlike a chat binding, this checkpoint becomes usable before the attempt
//! settles. It survives a dead runner, but only for this call and account.
use super::*;
use rusqlite::params;
use sha2::{Digest, Sha256};

pub(super) struct Checkpoint {
    store: Store,
    slot: String,
    owner: String,
    pub(super) replacing: bool,
}

impl Call<'_> {
    pub(in crate::turn) fn bind(
        &mut self,
        store: &Store,
        placed: &Value,
        settings: &mut Value,
    ) -> Result<()> {
        let fields = settings.as_object_mut().context("missing call settings")?;
        for name in ["thread_id", "require_existing_session", "fork_from"] {
            fields.remove(name);
        }
        if settings["runtime"] != "codex" {
            return Ok(());
        }
        ensure!(!self.key.is_empty(), "empty voice call identifier");
        let identity = json!([
            self.key,
            placed["job_id"],
            placed["worktree"],
            placed["conversation"]["owner_actor"],
            state::session(placed, settings),
        ]);
        let slot = format!("{:x}", Sha256::digest(identity.to_string()));
        let owner = uuid::Uuid::new_v4().to_string();
        let db = continuity::database(store)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS voice_calls(
                slot TEXT PRIMARY KEY, owner TEXT NOT NULL, thread TEXT
            )",
        )?;
        // Changing ownership and reading the last completed primer are one
        // operation. A delayed terminal frame from a prior claim cannot
        // promote its thread or delete the new owner's binding.
        let previous: Option<String> = db.query_row(
            "INSERT INTO voice_calls(slot,owner) VALUES(?1,?2)
             ON CONFLICT(slot) DO UPDATE SET owner=excluded.owner RETURNING thread",
            params![slot, owner],
            |row| row.get(0),
        )?;
        self.checkpoint = Some(Checkpoint {
            store: store.clone(),
            slot,
            owner,
            replacing: previous.is_some(),
        });
        if let Some(thread) = previous {
            ensure!(continuity::valid_thread(&thread), "invalid voice thread");
            settings["thread_id"] = json!(thread);
        }
        Ok(())
    }
}

impl Checkpoint {
    pub(super) fn warm(&self, thread: &str) -> Result<()> {
        ensure!(continuity::valid_thread(thread), "invalid voice thread");
        let changed = continuity::database(&self.store)?.execute(
            "UPDATE voice_calls SET thread=?3 WHERE slot=?1 AND owner=?2",
            params![self.slot, self.owner, thread],
        )?;
        ensure!(changed == 1, LeaseLost);
        Ok(())
    }

    pub(super) fn close(&self) -> Result<()> {
        let changed = continuity::database(&self.store)?.execute(
            "DELETE FROM voice_calls WHERE slot=?1 AND owner=?2",
            params![self.slot, self.owner],
        )?;
        ensure!(changed == 1, LeaseLost);
        Ok(())
    }
}

impl Drop for Checkpoint {
    fn drop(&mut self) {
        // Abandoning a cold setup must not leave a resumable thread.
        if !self.replacing
            && let Ok(db) = continuity::database(&self.store)
        {
            let _ = db.execute(
                "DELETE FROM voice_calls WHERE slot=?1 AND owner=?2 AND thread IS NULL",
                params![self.slot, self.owner],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_owner_can_warm_or_retire_a_call() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store(tmp.path().to_owned());
        let attempt = json!({"bot":"demo","job_id":"job","conversation":{"id":"room"},
            "message":{"sender_id":"keeper","refs":{"live_meeting":{"voice_call":"call"}}}});
        let open = |account: &str| -> Result<(Checkpoint, Value)> {
            let mut call = Call::from_attempt(&attempt).unwrap();
            let mut settings =
                json!({"runtime":"codex","subscription":account,"thread_id":"foreign"});
            call.bind(&store, &attempt, &mut settings)?;
            Ok((call.checkpoint.unwrap(), settings["thread_id"].take()))
        };
        let (first, thread) = open("one")?;
        assert!(thread.is_null());
        first.warm("prior")?;
        let (current, thread) = open("one")?;
        assert_eq!(thread, "prior");
        let (other, thread) = open("two")?;
        assert!(thread.is_null());
        other.close()?;
        assert!(first.warm("stale").unwrap_err().is::<LeaseLost>());
        assert!(first.close().unwrap_err().is::<LeaseLost>());
        current.warm("replacement")?;
        let (latest, thread) = open("one")?;
        assert_eq!(thread, "replacement");
        latest.close()?;
        assert!(open("one")?.1.is_null());
        Ok(())
    }
}
