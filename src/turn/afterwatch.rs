//! Background commands that outlive their turn. The caller owns every process
//! and reports each exit here. This module only stores what ended and sends
//! one report per turn. It never uses a process number or path from a record.
use crate::{
    hub::{Hub, Refusal, segment},
    redaction::mask_fixture,
    state,
};
use anyhow::{Context, Result, anyhow, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::time::Instant;

/// The hub refuses a report with more commands than this.
pub const COMMANDS: usize = 20;
const DESCRIPTION_CHARS: usize = 300;
const TAIL_CHARS: usize = 2000;
const DATABASE: &str = "afterwatch.sqlite";
const WITHHELD: &str =
    "[interrupted: the runner restarted while this command ran, so its output is withheld]";

/// Clones share one store. Open it once per runner, while the runner holds
/// its state lock.
#[derive(Clone)]
pub struct Watch(Arc<Inner>);

struct Inner {
    state: Mutex<State>,
    sending: tokio::sync::Mutex<()>,
    hub: Hub,
    // Declared last so the database closes before another watch can open it.
    _lock: File,
}

struct State {
    db: Connection,
    live: HashMap<String, Live>,
}

/// What must not reach the disk. A restart loses it.
struct Live {
    until: Instant,
    markers: Vec<String>,
}

impl Live {
    fn mask(&self, text: &str) -> String {
        let markers = self.markers.iter().map(String::as_str);
        mask_fixture(text.as_bytes(), markers, text.len())
    }
}

fn private_file(path: &Path) -> Result<File> {
    ensure!(!path.is_symlink(), "invalid background state");
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(options.open(path)?)
}

fn ci_watch(row: &Value) -> Option<String> {
    ["pr", "run"].into_iter().find_map(|kind| {
        let number = row["ci_watch"][kind].as_u64()?;
        Some(json!({kind:number}).to_string())
    })
}

fn tail(text: &str) -> &str {
    let start = text.char_indices().rev().nth(TAIL_CHARS - 1);
    &text[start.map_or(0, |(at, _)| at)..]
}

impl Watch {
    /// Commands left unfinished by an earlier runner end here as interrupted.
    /// Their exit codes are unknown and their output is withheld.
    pub fn open(root: &Path, hub: Hub) -> Result<Self> {
        let dir = state::temporary(root)?;
        let lock = private_file(&dir.join("afterwatch.lock"))?;
        lock.try_lock()
            .context("another watch owns this background state")?;
        for suffix in ["-journal", "-wal", "-shm"] {
            ensure!(
                !dir.join(format!("{DATABASE}{suffix}")).is_symlink(),
                "invalid background state"
            );
        }
        let path = dir.join(DATABASE);
        drop(private_file(&path)?);
        let db = Connection::open(path)?;
        // Overwrite delivered output instead of leaving it in free pages.
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS turns(
               id TEXT PRIMARY KEY, bot TEXT NOT NULL, thread TEXT NOT NULL,
               kept_ms INTEGER NOT NULL, refused INTEGER);
             CREATE TABLE IF NOT EXISTS commands(
               turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
               task TEXT NOT NULL, position INTEGER NOT NULL,
               description TEXT NOT NULL, ci_watch TEXT,
               ended INTEGER NOT NULL DEFAULT 0, exit INTEGER,
               killed INTEGER NOT NULL DEFAULT 0, tail TEXT NOT NULL DEFAULT '',
               PRIMARY KEY(turn, task));",
        )?;
        db.execute(
            "UPDATE commands SET ended=1, tail=?1 WHERE ended=0",
            [WITHHELD],
        )?;
        Ok(Self(Arc::new(Inner {
            state: Mutex::new(State {
                db,
                live: HashMap::new(),
            }),
            sending: tokio::sync::Mutex::new(()),
            hub,
            _lock: lock,
        })))
    }

    fn state(&self) -> Result<MutexGuard<'_, State>> {
        self.0
            .state
            .lock()
            .map_err(|_| anyhow!("background state is unavailable"))
    }

    /// Whether a command still runs or a report still waits for the hub. An
    /// unreadable store counts as busy, so the runner does not sleep on it.
    pub fn busy(&self) -> bool {
        let read = || -> Result<bool> {
            Ok(self
                .state()?
                .db
                .query_row("SELECT EXISTS(SELECT 1 FROM commands)", [], |row| {
                    row.get(0)
                })?)
        };
        read().unwrap_or(true)
    }

    /// Watch the shells in `Held::record()`. On an error nothing is watched,
    /// so the caller must stop them all. A record with no shells is ignored.
    pub fn keep(&self, attempt: &Value, thread: &str, record: Value, until: Instant) -> Result<()> {
        let rows = record["kept"]
            .as_array()
            .context("invalid background record")?;
        if rows.is_empty() {
            return Ok(());
        }
        ensure!(rows.len() <= COMMANDS, "too many background commands");
        let id = segment(attempt["id"].as_str().unwrap_or_default())?;
        let live = Live {
            until,
            markers: attempt["config"]["env"]
                .as_object()
                .into_iter()
                .flat_map(|env| env.values())
                .filter_map(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect(),
        };
        let mut state = self.state()?;
        let tx = state.db.transaction()?;
        tx.execute(
            "INSERT INTO turns(id,bot,thread,kept_ms) VALUES(?1,?2,?3,?4)",
            params![
                id,
                attempt["bot"].as_str().unwrap_or_default(),
                thread,
                chrono::Utc::now().timestamp_millis()
            ],
        )
        .context("could not start the background watch")?;
        for (position, row) in rows.iter().enumerate() {
            let task = row["task_id"].as_str().filter(|task| !task.is_empty());
            let description: String = live
                .mask(row["description"].as_str().unwrap_or_default())
                .chars()
                .take(DESCRIPTION_CHARS)
                .collect();
            tx.execute(
                "INSERT INTO commands(turn,task,position,description,ci_watch)
                 VALUES(?1,?2,?3,?4,?5)",
                params![
                    id,
                    task.context("unnamed background command")?,
                    i64::try_from(position)?,
                    description,
                    ci_watch(row)
                ],
            )
            .context("could not watch a background command")?;
        }
        tx.commit()?;
        state.live.insert(id.to_owned(), live);
        Ok(())
    }

    /// Record how one command ended. Give a signal as its negative number. A
    /// command ended by a signal after its run's limit counts as stopped by
    /// that limit. The first result stands. Later ones change nothing.
    pub fn finished(&self, id: &str, task_id: &str, exit_code: i32, output: &str) -> Result<()> {
        let state = self.state()?;
        let ended: Option<bool> = state
            .db
            .query_row(
                "SELECT ended FROM commands WHERE turn=?1 AND task=?2",
                [id, task_id],
                |row| row.get(0),
            )
            .optional()?;
        if ended.context("unknown background command")? {
            return Ok(());
        }
        let live = state.live.get(id).context("unknown background turn")?;
        let killed = exit_code < 0 && Instant::now() >= live.until;
        // The hub accepts only this range. Anything else is an unknown code.
        let exit = (-255..=255).contains(&exit_code).then_some(exit_code);
        // Mask before cutting, or half a value could survive at the edge.
        let clean = live.mask(output);
        state.db.execute(
            "UPDATE commands SET ended=1, exit=?3, killed=?4, tail=?5
             WHERE turn=?1 AND task=?2",
            params![id, task_id, exit, killed, tail(&clean)],
        )?;
        Ok(())
    }

    /// Tell the next turn on this thread what still runs, so it does not start
    /// the same commands again.
    pub fn note(&self, bot: &str, thread: &str) -> Result<Option<String>> {
        let state = self.state()?;
        let running = state
            .db
            .prepare(
                "SELECT c.description, t.kept_ms FROM commands c JOIN turns t ON t.id=c.turn
                 WHERE t.bot=?1 AND t.thread=?2 AND c.ended=0 ORDER BY t.rowid, c.position",
            )?
            .query_map([bot, thread], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if running.is_empty() {
            return Ok(None);
        }
        let names: Vec<_> = running
            .into_iter()
            .map(|(name, ms)| {
                let since = chrono::DateTime::from_timestamp_millis(ms)
                    .map(|time| time.format(" (since %Y-%m-%d %H:%M UTC)").to_string())
                    .unwrap_or_default();
                format!("\"{name}\"{since}")
            })
            .collect();
        Ok(Some(format!(
            "These background commands from an earlier turn are still running: \
             {}. Ignore any notice that they stopped. Do not start them again. One message will \
             give their exit codes and last output when all have ended.",
            names.join("; ")
        )))
    }

    /// Report each turn whose commands have all ended. A report the hub could
    /// not take stays saved for the next call with the same key and body.
    pub async fn tick(&self) -> Result<()> {
        let _pass = self.0.sending.lock().await;
        let mut failure = None;
        for id in self.ready()? {
            let body = self.report(&id)?;
            let sent = self
                .0
                .hub
                .post(
                    &format!("attempts/{id}/background-done"),
                    &body,
                    &format!("background-done:{id}"),
                )
                .await;
            let Err(error) = sent else {
                self.close(&id, None)?;
                continue;
            };
            match error.downcast_ref::<Refusal>() {
                Some(refusal) if refusal.retry() => {}
                Some(refusal) => self.close(&id, Some(refusal.status))?,
                None => failure = failure.or(Some(error)),
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn ready(&self) -> Result<Vec<String>> {
        let state = self.state()?;
        let ids = state
            .db
            .prepare(
                "SELECT id FROM turns WHERE refused IS NULL AND NOT EXISTS
                   (SELECT 1 FROM commands WHERE turn=id AND ended=0) ORDER BY rowid",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    fn report(&self, id: &str) -> Result<Value> {
        type Row = (String, Option<i64>, bool, Option<String>, String);
        let state = self.state()?;
        let rows = state
            .db
            .prepare(
                "SELECT description, exit, killed, ci_watch, tail FROM commands
                 WHERE turn=?1 ORDER BY position",
            )?
            .query_map([id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<Row>>>()?;
        let commands = rows
            .into_iter()
            .map(|(description, exit, killed, watch, tail)| {
                let watch: Value = watch
                    .map(|text| serde_json::from_str(&text))
                    .transpose()?
                    .unwrap_or_default();
                Ok(
                    json!({"description":description,"exit":exit,"killed":killed,
                    "ci_watch":watch,"tail":tail}),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"commands":commands}))
    }

    /// A refused turn keeps only its id and status, so it cannot be sent again.
    fn close(&self, id: &str, refused: Option<u16>) -> Result<()> {
        let mut state = self.state()?;
        let tx = state.db.transaction()?;
        tx.execute("DELETE FROM commands WHERE turn=?1", [id])?;
        if let Some(status) = refused {
            tx.execute(
                "UPDATE turns SET refused=?2, bot='', thread='' WHERE id=?1",
                params![id, status],
            )?;
        } else {
            tx.execute("DELETE FROM turns WHERE id=?1", [id])?;
        }
        tx.commit()?;
        state.live.remove(id);
        Ok(())
    }
}
