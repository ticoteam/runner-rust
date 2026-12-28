//! Inspect only the last step appended during a prompt. Synthetic workers
//! own the whole fixture. No provider path, home or environment is consulted.
use super::*;
use rusqlite::{Connection, OpenFlags};
use tempfile::NamedTempFile;
use tokio::time::{Duration, Instant};

fn invalid_signature(text: &str) -> bool {
    static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\bmessages\.[0-9]+\.content\.[0-9]+",
            r"(?:\.thinking\.signature: Field required|: Invalid `signature` in `thinking` block)\b"
        ))
        .unwrap()
    });
    SIGNATURE.is_match(text)
}

pub(super) fn rejected(error: &Value) -> bool {
    [&error["message"], &error["data"], &error["data"]["message"]]
        .iter()
        .any(|field| field.as_str().is_some_and(invalid_signature))
}

pub(super) struct Log {
    file: NamedTempFile,
    before: Option<i64>,
    silent: bool,
    deadline: Option<Instant>,
}

impl Log {
    pub(super) fn fixture(case: &str) -> Result<Option<Self>> {
        let silent = match case {
            "acp-broken" => false,
            "acp-broken-silent" => true,
            _ => return Ok(None),
        };
        let file = NamedTempFile::new()?;
        Connection::open(file.path())?.execute_batch(
            "CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)",
        )?;
        let mut log = Self {
            file,
            before: None,
            silent,
            deadline: None,
        };
        log.checkpoint();
        Ok(Some(log))
    }

    fn read(&self) -> Option<Connection> {
        let db =
            Connection::open_with_flags(self.file.path(), OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        db.busy_timeout(Duration::from_millis(100)).ok()?;
        db.execute_batch("PRAGMA trusted_schema=OFF").ok()?;
        Some(db)
    }

    fn checkpoint(&mut self) {
        self.before = self.read().and_then(|db| {
            db.query_row("SELECT coalesce(max(idx),-1) FROM steps", [], |row| {
                row.get::<_, i64>(0)
            })
            .ok()
        });
    }

    // Simulate an append by the fake provider. Only these fixed fixtures
    // can reach disk, never a prompt, frame payload or diagnostic.
    pub(super) fn record_error(&mut self) -> Result<()> {
        let db = Connection::open(self.file.path())?;
        let sql = "INSERT INTO steps(step_type,step_payload) VALUES(17,?1)";
        if self.silent {
            let text = "messages.8.content.11.thinking.signature: Field required";
            db.execute(sql, [text.as_bytes()])?;
            // Start only once the synthetic child has acknowledged the
            // prompt. The child deliberately omits its RPC reply.
            self.deadline = Some(Instant::now() + Duration::from_millis(200));
        } else {
            db.execute(
                sql,
                ["messages.12.content.4: Invalid `signature` in `thinking` block"],
            )?;
        }
        Ok(())
    }

    fn broken(&self) -> bool {
        let (Some(before), Some(db)) = (self.before, self.read()) else {
            return false;
        };
        // A later non-error step supersedes an earlier error. Cast both
        // TEXT and BLOB to bytes before applying the payload limit.
        db.query_row(
            "SELECT step_type,substr(CAST(step_payload AS BLOB),1,16384)
             FROM steps WHERE idx>?1 ORDER BY idx DESC LIMIT 1",
            [before],
            |row| {
                let kind: i64 = row.get(0)?;
                let bytes: Vec<u8> = row.get(1)?;
                Ok(kind == 17 && invalid_signature(&String::from_utf8_lossy(&bytes)))
            },
        )
        .unwrap_or(false)
    }
}

impl Adapter {
    pub(crate) fn acp_silence_deadline(&self) -> Option<Instant> {
        self.turn.acp.log.as_ref()?.deadline
    }

    pub(crate) fn acp_silence(&mut self) -> Vec<Effect> {
        if self.active() {
            if self.acp_broken_step() {
                self.acp_forget();
            } else {
                self.fail(failure("Antigravity sent no reply"));
            }
        }
        self.drain()
    }

    pub(crate) fn acp_broken(&self) -> bool {
        self.turn.acp.broken
    }

    pub(super) fn acp_broken_step(&self) -> bool {
        self.turn.acp.log.as_ref().is_some_and(Log::broken)
    }

    pub(super) fn acp_forget(&mut self) {
        self.turn.acp.broken = true;
        self.fail(failure(
            "Antigravity rejected the saved conversation. The next message will start a new conversation with this thread's history.",
        ));
        self.connected = false;
        self.confirmed = false;
        self.thread = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_final_error_can_invalidate_the_conversation() -> Result<()> {
        let mut log = Log::fixture("acp-broken")?.unwrap();
        let db = Connection::open(log.file.path())?;
        db.execute("INSERT INTO steps VALUES(4294967296,15,'ok')", [])?;
        log.record_error()?;
        assert!(log.broken());
        log.checkpoint();
        assert!(!log.broken());
        for text in [
            "thinking signature",
            "messages.1.content.x.thinking.signature: Field required",
            "messages.1.content.9.thinking.signature: Field requirement",
        ] {
            db.execute(
                "INSERT INTO steps(step_type,step_payload) VALUES(17,?1)",
                [text],
            )?;
            assert!(!log.broken());
        }
        log.record_error()?;
        db.execute(
            "INSERT INTO steps(step_type,step_payload) VALUES(15,'ok')",
            [],
        )?;
        assert!(!log.broken());
        db.execute_batch("DROP TABLE steps")?;
        log.checkpoint();
        assert!(log.before.is_none());
        assert!(!log.broken());
        Ok(())
    }
}
