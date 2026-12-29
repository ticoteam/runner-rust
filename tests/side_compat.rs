use anyhow::{Context, Result};
use runner_rust::jobs::{SideJobs, SideState};
use rusqlite::Connection;
use serde_json::json;
use std::{fs, path::PathBuf};

#[tokio::test]
async fn shared_side_results_survive_restart_and_external_updates() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let peer = Connection::open(root.join("runner.sqlite"))?;
    // CI supplies the pinned checkout. Use just its SQL, without executing Python.
    if let Some(reference) = std::env::var_os("REFERENCE") {
        let source = fs::read_to_string(PathBuf::from(reference).join("runner_support/state.py"))?;
        let (schema, _) = source
            .split_once("c.executescript(\"\"\"")
            .and_then(|(_, tail)| tail.split_once("\"\"\")"))
            .context("pinned SQLite initialization script missing")?;
        peer.execute_batch(schema)?;
    } else {
        SideState::open(root)?;
    }
    peer.execute_batch("
        INSERT INTO import_cursors VALUES ('meetings:zoom:team','2026-10-01T00:00:00Z');
        INSERT INTO imports VALUES ('meetings:zoom:team','m1','r1','original');
        INSERT INTO close_transcript_pending VALUES ('call','c1','01','02'),('meeting','c1','02','03');
        INSERT INTO left_out_reported VALUES ('one','a','v1'),('one','old','v1'),('two','a','v1');
    ")?;
    let tick = json!({
        "importers":[{"source":"zoom"}], "close":true,
        "side_results":[
            {"kind":"meetings","source":"zoom","scope":"team","cursor":"2026-10-02T00:00:00Z",
             "records":[{"external_id":"m1","revision":"r2"}]},
            {"kind":"close","resource_type":"call","cursor":"2026-10-03T00:00:00Z",
             "records":[{"status":"pending","external_id":"c1","created":"09","checked":"10"}]},
            {"kind":"left_out","bot":"one","files":[["a","v1"],["b","v1"]]}
        ]
    });
    let mut side = SideJobs::new(root)?;
    let first = side.tick(0, &tick).await?;
    side.shutdown().await;
    let first = &first["side_results"];
    assert_eq!(first[0]["remembered"], 1);
    assert_eq!(first[1]["pending"][0]["resource_type"], "meeting");
    assert_eq!(first[1]["pending"][1]["created"], "01");
    assert_eq!(first[1]["pending"][1]["last_checked"], "10");
    assert_eq!(first[2]["unreported"], json!(["b"]));
    let visible: bool = peer.query_row(
        "
        SELECT EXISTS(SELECT 1 FROM imports WHERE source='meetings:zoom:team' AND external_id='m1'
                          AND phase='r2' AND meeting_id='original')
           AND EXISTS(SELECT 1 FROM import_cursors WHERE source='meetings:zoom:team'
                          AND cursor='2026-10-02T00:00:00Z')
           AND EXISTS(SELECT 1 FROM close_transcript_pending WHERE resource_type='call'
                          AND external_id='c1' AND created='01' AND last_checked='10')
           AND EXISTS(SELECT 1 FROM left_out_reported WHERE bot='two' AND path='a')
           AND NOT EXISTS(SELECT 1 FROM left_out_reported WHERE bot='one' AND path='old')",
        [],
        |row| row.get(0),
    )?;
    assert!(visible);

    peer.execute_batch(
        "
        UPDATE import_cursors SET cursor='2026-10-04T00:00:00Z' WHERE source='meetings:zoom:team';
        UPDATE left_out_reported SET stamp='v2' WHERE bot='one' AND path='a';
    ",
    )?;
    let mut restarted = SideJobs::new(root)?;
    let replay = restarted.tick(0, &tick).await?;
    let replay = &replay["side_results"];
    assert_eq!(replay[0]["remembered"], 0);
    assert_eq!(replay[0]["cursor"], "2026-10-04T00:00:00Z");
    assert_eq!(replay[2]["unreported"], json!(["a"]));
    let finish = json!({"close":true,"side_results":[
        {"kind":"close","resource_type":"call","records":[{"external_id":"c1","status":"finished"}]},
        {"kind":"close","resource_type":"meeting","records":[{"external_id":"c1","status":"gone"}]},
        {"kind":"left_out","bot":"one","files":[["old","v1"]]}
    ]});
    let end = restarted.tick(1, &finish).await?;
    restarted.shutdown().await;
    assert_eq!(end["side_results"][1]["pending"], json!([]));
    assert_eq!(end["side_results"][2]["unreported"], json!(["old"]));
    let state = SideState::open(root)?;
    let key = "close-transcripts:call";
    assert_eq!(
        state.import_cursor(key, None)?.as_deref(),
        Some("2026-10-03T00:00:00Z")
    );
    assert_eq!(
        state.import_phase(key, "c1", None, None)?.as_deref(),
        Some("finished")
    );
    assert_eq!(
        state.import_phase("close-transcripts:meeting", "c1", None, None)?,
        None
    );
    Ok(())
}

#[test]
fn opaque_cursors_and_independent_pending_keys_round_trip() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let state = SideState::open(tmp.path())?;
    assert_eq!(state.import_cursor("demo", None)?, None);
    state.import_cursor("demo", Some("42"))?;
    state.import_phase("demo", "item", Some("a"), Some("before"))?;
    state.import_phase("demo", "item", Some("b"), Some("after"))?;
    assert_eq!(
        state
            .import_phase("demo", "item", Some(""), None)?
            .as_deref(),
        Some("b")
    );
    let row = state.check_close("call", "same", "1", None)?;
    assert_eq!(row.last_checked, row.created);
    state.check_close("meeting", "same", "2", Some(""))?;
    drop(state);
    let state = SideState::open(tmp.path())?;
    assert_eq!(state.import_cursor("demo", None)?.as_deref(), Some("42"));
    assert_eq!(state.close_pending(1)?, vec![row]);
    state.remove_close("call", "same")?;
    state.remove_close("call", "same")?;
    assert_eq!(state.pending_close("call", "same")?, None);
    assert_eq!(
        state
            .pending_close("meeting", "same")?
            .unwrap()
            .last_checked,
        "2"
    );
    let peer = Connection::open(tmp.path().join("runner.sqlite"))?;
    let id: String = peer.query_row(
        "SELECT meeting_id FROM imports WHERE source='demo' AND external_id='item'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(id, "after");
    Ok(())
}

#[tokio::test]
async fn stopped_or_failed_windows_do_not_stamp_progress() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut jobs = SideJobs::new(tmp.path())?;
    let mut input = json!({"importers":[],"side_results":[
        {"kind":"meetings","source":"zoom","scope":"empty","cursor":"invalid",
         "records":[{"external_id":"i","revision":"r1"}]}
    ]});
    assert_eq!(
        jobs.tick(0, &input).await?["side_results"][0]["skipped"],
        true
    );
    input["importers"] = json!([{"source":"zoom"}]);
    assert!(jobs.tick(60, &input).await.is_err());
    jobs.shutdown().await;
    let state = SideState::open(tmp.path())?;
    assert_eq!(
        state.import_phase("meetings:zoom:empty", "i", None, None)?,
        None
    );
    assert_eq!(state.import_cursor("meetings:zoom:empty", None)?, None);
    Ok(())
}
