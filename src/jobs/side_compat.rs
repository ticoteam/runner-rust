//! The synthetic side jobs and the reference helpers share the same SQLite rows.
use anyhow::{Result, ensure};
use chrono::DateTime;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub struct SideState(Connection);

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct PendingClose {
    pub resource_type: String,
    pub external_id: String,
    pub created: String,
    pub last_checked: String,
}

impl PendingClose {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            resource_type: row.get(0)?,
            external_id: row.get(1)?,
            created: row.get(2)?,
            last_checked: row.get(3)?,
        })
    }
}

impl SideState {
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self(crate::shared::open(root)?))
    }

    pub fn import_cursor(&self, source: &str, cursor: Option<&str>) -> Result<Option<String>> {
        if let Some(cursor) = cursor {
            self.0.execute(
                "INSERT OR REPLACE INTO import_cursors(source,cursor) VALUES (?1,?2)",
                [source, cursor],
            )?;
            return Ok(Some(cursor.to_owned()));
        }
        Ok(self
            .0
            .query_row(
                "SELECT cursor FROM import_cursors WHERE source=?1",
                [source],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn import_phase(
        &self,
        source: &str,
        external_id: &str,
        phase: Option<&str>,
        meeting_id: Option<&str>,
    ) -> Result<Option<String>> {
        if let Some(phase) = phase.filter(|s| !s.is_empty()) {
            self.0.execute(
                "INSERT INTO imports(source,external_id,phase,meeting_id) VALUES (?1,?2,?3,?4)
                 ON CONFLICT(source,external_id) DO UPDATE SET
                    phase=?3, meeting_id=coalesce(?4,meeting_id)",
                params![source, external_id, phase, meeting_id],
            )?;
            return Ok(Some(phase.to_owned()));
        }
        Ok(self
            .0
            .query_row(
                "SELECT phase FROM imports WHERE source=?1 AND external_id=?2",
                [source, external_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn close_pending(&self, limit: i64) -> Result<Vec<PendingClose>> {
        let mut stmt = self.0.prepare(
            "SELECT resource_type,external_id,created,last_checked
             FROM close_transcript_pending ORDER BY last_checked LIMIT ?1",
        )?;
        Ok(stmt
            .query_map([limit], PendingClose::read)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn pending_close(&self, kind: &str, id: &str) -> Result<Option<PendingClose>> {
        Ok(self.0.query_row(
            "SELECT resource_type,external_id,created,last_checked FROM close_transcript_pending
             WHERE resource_type=?1 AND external_id=?2",
            [kind, id],
            PendingClose::read,
        ).optional()?)
    }

    pub fn check_close(
        &self,
        kind: &str,
        id: &str,
        created: &str,
        checked: Option<&str>,
    ) -> Result<PendingClose> {
        let checked = checked.filter(|s| !s.is_empty()).unwrap_or(created);
        Ok(self.0.query_row(
            "INSERT INTO close_transcript_pending(resource_type,external_id,created,last_checked)
             VALUES (?1,?2,?3,?4)
             ON CONFLICT(resource_type,external_id) DO UPDATE SET last_checked=?4
             RETURNING resource_type,external_id,created,last_checked",
            [kind, id, created, checked],
            PendingClose::read,
        )?)
    }

    pub fn remove_close(&self, kind: &str, id: &str) -> Result<()> {
        self.0.execute(
            "DELETE FROM close_transcript_pending WHERE resource_type=?1 AND external_id=?2",
            [kind, id],
        )?;
        Ok(())
    }

    /// A complete snapshot for one bot. Missing files are eligible again if they return.
    pub fn unreported(&self, bot: &str, files: &[(String, String)]) -> Result<Vec<String>> {
        let tx = self.0.unchecked_transaction()?;
        let previous = {
            let mut stmt = tx.prepare("SELECT path,stamp FROM left_out_reported WHERE bot=?1")?;
            stmt.query_map([bot], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?
        };
        tx.execute("DELETE FROM left_out_reported WHERE bot=?1", [bot])?;
        let mut changed = vec![];
        for (path, stamp) in files {
            if previous.get(path) != Some(stamp) {
                changed.push(path.clone());
            }
            tx.execute(
                "INSERT OR REPLACE INTO left_out_reported(bot,path,stamp) VALUES (?1,?2,?3)",
                params![bot, path, stamp],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }
}

// Fixtures describe successful provider windows. The child itself has no account
// credentials or network access. A window and its cursor commit together.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SideResult {
    Meetings {
        source: String,
        scope: String,
        cursor: Option<String>,
        records: Vec<Meeting>,
    },
    Close {
        resource_type: String,
        cursor: Option<String>,
        records: Vec<Activity>,
    },
    LeftOut {
        bot: String,
        files: Vec<(String, String)>,
    },
}

#[derive(Deserialize)]
struct Meeting {
    external_id: String,
    revision: String,
    meeting_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Activity {
    Pending {
        external_id: String,
        created: String,
        checked: Option<String>,
    },
    Finished {
        external_id: String,
    },
    Gone {
        external_id: String,
    },
}

impl SideState {
    fn advance(&self, key: &str, cursor: Option<&str>) -> Result<Option<String>> {
        let current = self.import_cursor(key, None)?;
        if let Some(next) = cursor {
            let end = DateTime::parse_from_rfc3339(next)?;
            if let Some(start) = &current
                && DateTime::parse_from_rfc3339(start)? >= end
            {
                return Ok(current);
            }
            return self.import_cursor(key, Some(next));
        }
        Ok(current)
    }

    pub(super) fn apply(&self, batch: &Value, sources: &[String], close: bool) -> Result<Value> {
        let mut results = vec![];
        for result in serde_json::from_value::<Vec<SideResult>>(batch.clone())? {
            results.push(match result {
                SideResult::Meetings {
                    source,
                    scope,
                    cursor,
                    records,
                } if sources.contains(&source) => {
                    let key = format!("meetings:{source}:{scope}");
                    let tx = self.0.unchecked_transaction()?;
                    let mut remembered = 0;
                    for item in records {
                        let id = &item.external_id;
                        if !item.revision.is_empty()
                            && self.import_phase(&key, id, None, None)?.as_ref()
                                != Some(&item.revision)
                        {
                            self.import_phase(
                                &key,
                                id,
                                Some(&item.revision),
                                item.meeting_id.as_deref(),
                            )?;
                            remembered += 1;
                        }
                    }
                    let cursor = self.advance(&key, cursor.as_deref())?;
                    tx.commit()?;
                    json!({"cursor":cursor,"remembered":remembered})
                }
                SideResult::Close {
                    resource_type,
                    cursor,
                    records,
                } if close => {
                    let kind = resource_type.as_str();
                    ensure!(matches!(kind, "call" | "meeting"), "unknown Close activity");
                    let key = format!("close-transcripts:{kind}");
                    let tx = self.0.unchecked_transaction()?;
                    for item in records {
                        match item {
                            Activity::Pending {
                                external_id,
                                created,
                                checked,
                            } => {
                                self.check_close(kind, &external_id, &created, checked.as_deref())?;
                            }
                            Activity::Finished { external_id } => {
                                self.remove_close(kind, &external_id)?;
                                self.import_phase(&key, &external_id, Some("finished"), None)?;
                            }
                            Activity::Gone { external_id } => {
                                self.remove_close(kind, &external_id)?
                            }
                        }
                    }
                    let cursor = self.advance(&key, cursor.as_deref())?;
                    tx.commit()?;
                    json!({"cursor":cursor, "pending":self.close_pending(100)?})
                }
                SideResult::LeftOut { bot, files } => {
                    json!({"unreported":self.unreported(&bot, &files)?})
                }
                _ => json!({"skipped":true}),
            });
        }
        Ok(Value::Array(results))
    }
}
