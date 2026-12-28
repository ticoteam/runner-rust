//! Inspect only the last step appended during a prompt. Synthetic workers
//! own the whole fixture. No provider path, home or environment is consulted.
use super::*;
use rusqlite::{Connection, OpenFlags};
use tempfile::NamedTempFile;
use tokio::time::Duration;

pub(super) fn invalid_signature(text: &str) -> bool {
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

enum Script {
    Text,
    Blob,
    /// Step type and opaque text come from the synthetic update.
    Frames,
}

/// The error a prompt's last step records, and whether the model had
/// answered in an earlier step of the same prompt.
pub(super) struct Step {
    pub(super) text: String,
    pub(super) answered: bool,
}

const ANSWER: i64 = 15;
const ERROR: i64 = 17;

pub(super) struct Log {
    file: NamedTempFile,
    before: Option<i64>,
    script: Script,
}

impl Log {
    pub(super) fn fixture(case: &str) -> Result<Option<Self>> {
        let script = match case {
            "acp-broken" => Script::Text,
            "acp-broken-silent" => Script::Blob,
            "acp-steps" => Script::Frames,
            _ => return Ok(None),
        };
        let file = NamedTempFile::new()?;
        Connection::open(file.path())?.execute_batch(
            "CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)",
        )?;
        let mut log = Self {
            file,
            before: None,
            script,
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

    pub(super) fn checkpoint(&mut self) {
        self.before = self.read().and_then(|db| {
            db.query_row("SELECT coalesce(max(idx),-1) FROM steps", [], |row| {
                row.get::<_, i64>(0)
            })
            .ok()
        });
    }

    // Simulate an append by the fake provider. The two recovery fixtures
    // write fixed text. Only the acp-steps case takes it from its frames.
    // A prompt, reply or diagnostic never reaches disk.
    pub(super) fn append(&mut self, update: &Value) -> Result<()> {
        let db = Connection::open(self.file.path())?;
        let sql = "INSERT INTO steps(step_type,step_payload) VALUES(?1,?2)";
        match self.script {
            Script::Text => {
                let text = "messages.12.content.4: Invalid `signature` in `thinking` block";
                db.execute(sql, (ERROR, text))?;
            }
            Script::Blob => {
                let text = "messages.8.content.11.thinking.signature: Field required";
                db.execute(sql, (ERROR, text.as_bytes()))?;
            }
            Script::Frames => {
                let text = string(&update["text"]);
                ensure!(text.len() <= 64 * 1024, "oversized fixture step");
                let kind = update["step"].as_i64().unwrap_or(ERROR);
                db.execute(sql, (kind, text))?;
            }
        }
        Ok(())
    }

    pub(super) fn error(&self) -> Option<Step> {
        let (before, db) = (self.before?, self.read()?);
        // One snapshot for both reads, so a step written meanwhile cannot
        // count as an answer before the error. A later non-error step
        // supersedes an earlier error. Cast both TEXT and BLOB to bytes
        // before applying the payload limit.
        let tx = db.unchecked_transaction().ok()?;
        let (kind, bytes) = tx
            .query_row(
                "SELECT step_type,substr(CAST(step_payload AS BLOB),1,16384)
                 FROM steps WHERE idx>?1 ORDER BY idx DESC LIMIT 1",
                [before],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
            )
            .ok()?;
        if kind != ERROR {
            return None;
        }
        let answered = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM steps WHERE idx>?1 AND step_type=?2)",
                [before, ANSWER],
                |row| row.get::<_, bool>(0),
            )
            .ok()?;
        Some(Step {
            text: String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned(),
            answered,
        })
    }
}

impl Adapter {
    pub(crate) fn acp_broken(&self) -> bool {
        self.turn.acp.broken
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

    fn broken(log: &Log) -> bool {
        log.error()
            .is_some_and(|step| invalid_signature(&step.text))
    }

    #[test]
    fn only_a_new_final_error_can_invalidate_the_conversation() -> Result<()> {
        let mut log = Log::fixture("acp-broken")?.unwrap();
        let db = Connection::open(log.file.path())?;
        db.execute("INSERT INTO steps VALUES(4294967296,15,'ok')", [])?;
        log.append(&Value::Null)?;
        assert!(broken(&log));
        log.checkpoint();
        assert!(!broken(&log));
        for text in [
            "thinking signature",
            "messages.1.content.x.thinking.signature: Field required",
            "messages.1.content.9.thinking.signature: Field requirement",
        ] {
            db.execute(
                "INSERT INTO steps(step_type,step_payload) VALUES(17,?1)",
                [text],
            )?;
            assert!(!broken(&log));
        }
        log.append(&Value::Null)?;
        db.execute(
            "INSERT INTO steps(step_type,step_payload) VALUES(15,'ok')",
            [],
        )?;
        assert!(!broken(&log));
        db.execute_batch("DROP TABLE steps")?;
        log.checkpoint();
        assert!(log.before.is_none());
        assert!(!broken(&log));
        Ok(())
    }
}
