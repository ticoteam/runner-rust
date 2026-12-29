//! A kept Claude is replaced if someone else went on in its session, or if
//! that cannot be ruled out. The managed cases need the driver and synthetic
//! child hooks in docs/claude_transcript.md. Every file and hub is synthetic.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use runner_rust::{
    providers::{Adapter, Effect},
    state,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const SESSION: &str = "33333333-3333-4333-8333-333333333333";
const STOPPED: &str = "[Request interrupted by user]";
const STOPPED_TOOL: &str = "[Request interrupted by user for tool use]";

fn row(kind: &str, uuid: &str, content: Value) -> Value {
    json!({"type":kind,"uuid":uuid,"message":{"role":kind,"content":content}})
}

fn asked(uuid: &str, text: &str) -> Value {
    row("user", uuid, json!(text))
}

fn said(uuid: &str) -> Value {
    row("assistant", uuid, json!([{"type":"text","text":"Hi"}]))
}

fn flagged(flag: &str, size: usize) -> Value {
    let mut row = asked("injected", &"x".repeat(size));
    row[flag] = json!(true);
    row
}

fn begin(a: &mut Adapter) -> Value {
    a.begin("first")
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Write(frame) => Some(frame),
            _ => None,
        })
        .unwrap()
}

/// A process that emitted the messages `u1` and `a1`, and its HOME.
struct Kept {
    home: tempfile::TempDir,
    adapter: Adapter,
}

impl Kept {
    fn new() -> Self {
        let mut adapter = Adapter::new("claude", json!({"thread_id":SESSION})).unwrap();
        begin(&mut adapter);
        adapter.receive(asked("u1", "Hi"));
        adapter.receive(said("a1"));
        let kept = Self {
            home: tempfile::tempdir().unwrap(),
            adapter,
        };
        fs::create_dir_all(kept.path().parent().unwrap()).unwrap();
        kept
    }

    fn path(&self) -> PathBuf {
        self.home
            .path()
            .join(format!(".claude/projects/fixture/{SESSION}.jsonl"))
    }

    fn write(&self, rows: &[Value]) {
        let text: String = rows.iter().map(|row| format!("{row}\n")).collect();
        fs::write(self.path(), text).unwrap();
    }

    fn append(&self, text: &str) {
        let mut file = OpenOptions::new().append(true).open(self.path()).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn missed(&self) -> bool {
        self.adapter
            .claude_transcript(self.home.path())
            .unwrap()
            .missed()
    }

    fn missed_with(&self, rows: &[Value]) -> bool {
        self.write(rows);
        self.missed()
    }
}

#[test]
fn only_a_message_after_the_processs_own_shows_someone_went_on() {
    let kept = Kept::new();
    let own = [asked("u1", "Hi"), said("a1")];
    let with = |more: &[Value]| [&own[..], more].concat();
    assert!(!kept.missed_with(&own));
    // Earlier history is not a sign, nor is a message it has yet to write.
    assert!(!kept.missed_with(&[asked("p0", "Before"), said("p1"), asked("u1", "Hi")]));
    assert!(kept.missed_with(&with(&[asked("t1", "From a terminal")])));
    assert!(kept.missed_with(&with(&[said("t2")])));
    // Its own later message proves that it took part after the other one.
    assert!(!kept.missed_with(&[asked("u1", "Hi"), asked("t1", "Other"), said("a1")]));
    // These rows are not messages between a person and Claude.
    for flag in ["isSidechain", "isMeta", "isCompactSummary"] {
        assert!(!kept.missed_with(&with(&[flagged(flag, 1)])), "{flag}");
    }
    let unnamed = json!({"type":"user","message":{"content":"No ID"}});
    let state = json!({"type":"cost-state","uuid":"c1","totalCostUSD":1});
    assert!(!kept.missed_with(&with(&[unnamed, state])));
}

#[test]
fn rows_a_stop_leaves_do_not_show_that_someone_went_on() {
    let kept = Kept::new();
    let own = [asked("u1", "Hi"), said("a1")];
    let with = |more: &[Value]| [&own[..], more].concat();
    let stop = |text: &str| row("user", "x", json!([{"type":"text","text":text}]));
    let refused = row(
        "user",
        "r",
        json!([{"type":"tool_result","tool_use_id":"t","is_error":true,
            "content":"The user doesn't want to proceed with this tool use. It was rejected."}]),
    );
    assert!(!kept.missed_with(&with(&[asked("x", STOPPED)])));
    assert!(!kept.missed_with(&with(&[stop(STOPPED)])));
    assert!(!kept.missed_with(&with(&[refused.clone(), stop(STOPPED_TOOL)])));
    // A refusal counts as part of a stop only when a tool was stopped.
    assert!(kept.missed_with(&with(&[refused.clone(), stop(STOPPED)])));
    assert!(kept.missed_with(&with(&[refused])));
    // Someone who went on and then stopped still went on.
    assert!(kept.missed_with(&with(&[asked("t1", "Other"), stop(STOPPED)])));
    assert!(kept.missed_with(&with(&[stop(STOPPED), asked("t1", "Other")])));
}

#[test]
fn a_transcript_that_cannot_be_checked_counts_as_changed() {
    let kept = Kept::new();
    assert!(kept.missed(), "no file");
    fs::create_dir(kept.path()).unwrap();
    assert!(kept.missed(), "not a file");
    fs::remove_dir(kept.path()).unwrap();
    assert!(kept.missed_with(&[]), "empty");
    assert!(kept.missed_with(&[asked("t1", "Other")]), "no own message");
    fs::write(kept.path(), b"\xff\xfe not JSON\n").unwrap();
    assert!(kept.missed(), "not a transcript");
    // Invalid text inside a complete row must not hide that row.
    kept.write(&[said("a1")]);
    let mut bytes = fs::read(kept.path()).unwrap();
    bytes.extend_from_slice(
        b"{\"type\":\"user\",\"uuid\":\"t1\",\"message\":{\"content\":\"\xff\"}}\n",
    );
    fs::write(kept.path(), bytes).unwrap();
    assert!(kept.missed(), "invalid text");
    fs::remove_dir_all(kept.home.path().join(".claude")).unwrap();
    assert!(kept.missed(), "no projects folder");
}

#[test]
fn a_partial_last_line_counts_only_once_it_is_complete() {
    let kept = Kept::new();
    kept.write(&[asked("u1", "Hi"), said("a1")]);
    let other = asked("t1", "From a terminal").to_string();
    let (start, rest) = other.split_at(20);
    kept.append(start);
    assert!(!kept.missed());
    kept.append(rest);
    assert!(!kept.missed(), "no newline yet");
    kept.append("\n");
    assert!(kept.missed());
    // Its own message is no anchor either until the line ends.
    fs::write(kept.path(), said("a1").to_string()).unwrap();
    assert!(kept.missed());
}

#[test]
fn a_wider_read_looks_past_a_long_tail_but_has_a_limit() {
    let kept = Kept::new();
    let mib = 1 << 20;
    // One injected row fills the first read, so only the second finds a1.
    assert!(!kept.missed_with(&[said("a1"), flagged("isMeta", 3 * mib)]));
    kept.append(&format!("{}\n", asked("t1", "Other")));
    assert!(kept.missed());
    assert!(!kept.missed_with(&[said("a1"), flagged("isMeta", 31 * mib)]));
    assert!(kept.missed_with(&[said("a1"), flagged("isMeta", 33 * mib)]));
}

#[test]
fn only_main_messages_with_an_id_are_compared() {
    let home = tempfile::tempdir().unwrap();
    let mut a = Adapter::new("claude", json!({"thread_id":SESSION})).unwrap();
    begin(&mut a);
    let mut nested = said("s1");
    nested["parent_tool_use_id"] = json!("agent");
    a.receive(nested);
    a.receive(json!({"type":"assistant","message":{"content":[]}}));
    a.receive(json!({"type":"system","subtype":"init","session_id":SESSION,"uuid":"i1"}));
    // Nothing to compare, so a missing file is no reason to replace it.
    assert!(a.claude_transcript(home.path()).is_none());
    a.receive(json!({"type":"result","subtype":"success","result":"one"}));
    assert!(!a.active());
    // A message the echo rule drops still belongs to this process.
    begin(&mut a);
    a.receive(said("early"));
    assert!(a.claude_transcript(home.path()).is_some());
    // A new process has emitted nothing yet.
    a.exit(1, "");
    begin(&mut a);
    assert!(a.claude_transcript(home.path()).is_none());
}

#[test]
fn a_session_name_cannot_lead_to_another_file() {
    let mut kept = Kept::new();
    let outside = kept.home.path().join("outside.jsonl");
    fs::write(&outside, format!("{}\n", said("a1"))).unwrap();
    for session in ["../../../outside", outside.to_str().unwrap()] {
        let session = session.trim_end_matches(".jsonl");
        kept.adapter
            .receive(json!({"type":"system","subtype":"init","session_id":session}));
        assert_eq!(kept.adapter.thread_id(), Some(session));
        assert!(kept.missed(), "{session}");
    }
}

/// Each case is a valid transcript that would pass if the link were followed.
#[cfg(unix)]
#[test]
fn a_transcript_reached_through_a_link_or_an_alias_counts_as_changed() {
    use std::os::unix::fs::symlink;
    let own = [asked("u1", "Hi"), said("a1")];
    for part in [
        ".claude",
        ".claude/projects",
        ".claude/projects/fixture",
        "leaf",
    ] {
        let kept = Kept::new();
        assert!(!kept.missed_with(&own));
        let linked = if part == "leaf" {
            kept.path()
        } else {
            kept.home.path().join(part)
        };
        let moved = kept.home.path().join("moved");
        fs::rename(&linked, &moved).unwrap();
        symlink(&moved, &linked).unwrap();
        assert_eq!(fs::read_to_string(kept.path()).unwrap().lines().count(), 2);
        assert!(kept.missed(), "{part}");
        fs::remove_file(&linked).unwrap();
        fs::rename(&moved, &linked).unwrap();
        assert!(!kept.missed(), "{part} restored");
    }

    let kept = Kept::new();
    kept.write(&own);
    let alias = kept.home.path().join("alias");
    fs::hard_link(kept.path(), &alias).unwrap();
    assert!(kept.missed(), "hard link");
    fs::remove_file(&alias).unwrap();
    let projects = kept.home.path().join(".claude/projects");
    symlink(projects.join("fixture"), projects.join("linked")).unwrap();
    fs::write(projects.join("notes"), "not a folder").unwrap();
    assert!(!kept.missed(), "neither entry is a project folder");
    fs::create_dir(projects.join("other")).unwrap();
    assert!(!kept.missed(), "no copy in the other project");
    fs::copy(
        kept.path(),
        projects.join("other").join(format!("{SESSION}.jsonl")),
    )
    .unwrap();
    assert!(kept.missed(), "two copies");
}

#[cfg(unix)]
#[test]
fn a_socket_in_place_of_a_transcript_counts_as_changed() {
    let kept = Kept::new();
    // Bind under a short name, since socket paths have a small size limit.
    let socket = kept.home.path().join("s");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    fs::rename(&socket, kept.path()).unwrap();
    assert!(kept.missed());
}

#[derive(Default)]
struct Trace {
    root: PathBuf,
    claims: VecDeque<Value>,
    threads: Vec<Value>,
    complete: HashMap<String, Value>,
}

type Hub = Arc<Mutex<Trace>>;

/// The one transcript below the runner's own temporary state folder.
fn transcript(root: &FsPath) -> Result<PathBuf> {
    let mut found = Vec::new();
    for work in fs::read_dir(root.join("runner-state/work"))? {
        let Ok(projects) = fs::read_dir(work?.path().join(".claude/projects")) else {
            continue;
        };
        for project in projects {
            for file in fs::read_dir(project?.path())? {
                found.push(file?.path());
            }
        }
    }
    ensure!(found.len() == 1, "expected one transcript: {found:?}");
    found.pop().context("missing transcript")
}

/// Act on the idle session just before the runner is given `word`.
fn meanwhile(root: &FsPath, word: &str) -> Result<()> {
    let rows = match word {
        "resumed" => vec![asked("t1", "From a terminal"), said("t2")],
        "stopped" => vec![asked("x1", STOPPED)],
        "unmatched" => {
            fs::write(transcript(root)?, format!("{}\n", asked("t1", "Other")))?;
            return Ok(());
        }
        "gone" => return Ok(fs::remove_file(transcript(root)?)?),
        #[cfg(unix)]
        "refilled" | "replaced" => return refill_home(root, word == "replaced"),
        _ => return Ok(()),
    };
    let mut file = OpenOptions::new().append(true).open(transcript(root)?)?;
    for row in rows {
        writeln!(file, "{row}")?;
    }
    Ok(())
}

async fn request(
    State(hub): State<Hub>,
    Path(path): Path<String>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    let body = body.map_or(Value::Null, |Json(value)| value);
    let mut parts = path.splitn(3, '/').skip(1);
    let id = parts.next().unwrap_or_default().to_owned();
    let operation = parts.next().unwrap_or_default();
    Json(match (path.as_str(), operation) {
        ("runners/desired", _) => json!({"features":{"run_session":true,"run_timings":true}}),
        ("runners/heartbeat", _) => json!({"turns_at_once":1}),
        ("jobs/claim", _) => {
            let next = hub.claims.pop_front();
            if let Some(word) = next.as_ref().and_then(|claim| claim["id"].as_str()) {
                meanwhile(&hub.root, word).unwrap();
            }
            json!({"attempt":next})
        }
        (_, "start-place") => json!({"reserved":true}),
        (_, "started") => {
            hub.threads.push(body["thread_id"].clone());
            json!({"started":true})
        }
        (_, "renew") => json!({"lease_seconds":60}),
        (_, "inputs") => json!({"messages":[]}),
        (_, "events") => {
            let last = body["events"].as_array().and_then(|rows| rows.last());
            json!({"ack_seq":last.map_or(json!(0), |row| row["seq"].clone())})
        }
        (_, "complete") => {
            hub.complete.insert(id, body);
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

/// Run each message in order through one runner and one conversation.
async fn conversation(words: &[&str]) -> Result<Trace> {
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    ensure!(address.port() >= 1024, "expected an unprivileged port");
    state::write(
        &root.path().join("runner.json"),
        &json!({"synthetic":true,"capacity":1,"url":format!("http://{address}")}),
    )?;
    let hub = Hub::default();
    {
        let mut hub = hub.lock().unwrap();
        hub.root = root.path().to_owned();
        hub.claims = words
            .iter()
            .map(|word| {
                json!({"id":word,"bot":"demo","lane":"main","conversation":{"id":"room"},
                    "message":{"id":format!("message-{word}"),"from_actor":"human:test","body":word},
                    "config":{"runtime":"claude","model":"synthetic",
                        "synthetic_case":"claude-echo", "compact_first":*word == "shorten"},
                    "lease_seconds":60})
            })
            .collect();
    }
    let app = Router::new()
        .route("/api/v2/{*path}", post(request).get(request))
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .route("/api/v2/runners/me/events", get(|| async { "" }))
        .with_state(hub.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let status = timeout(
        Duration::from_secs(30),
        Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .arg("--config")
            .arg(root.path().join("runner.json"))
            .args(["run", "--once"])
            .status(),
    )
    .await;
    server.abort();
    ensure!(status??.success(), "runner exited unsuccessfully");
    Ok(std::mem::take(&mut *hub.lock().unwrap()))
}

impl Trace {
    /// The child numbers the prompts it has read. A reply of 1 can only come
    /// from a new process, independently of what the runner reports.
    fn completed(&self, word: &str, warm: bool, round: u32) {
        let done = &self.complete[word];
        assert_eq!(done["outcome"], "completed", "{done}");
        assert_eq!(done["text"], format!("Said {round}: {word}"));
        assert_eq!(done["timings"]["warm"], warm, "{word}");
        // Replacing the process resumes the conversation it had.
        assert!(self.threads[0].is_string());
        assert!(self.threads.iter().all(|id| *id == self.threads[0]));
    }
}

#[tokio::test]
async fn a_kept_claude_compacts_once_before_the_requested_message() -> Result<()> {
    let ran = conversation(&["first", "shorten", "third"]).await?;
    ran.completed("first", false, 1);
    // Prompt two is /compact. Its result stays out of the user response.
    ran.completed("shorten", true, 3);
    ran.completed("third", true, 4);
    assert_eq!(
        ran.complete["shorten"]["session"],
        json!({"kind":"resumed", "why":"compacted", "detail":null})
    );
    assert_eq!(
        ran.complete["third"]["session"],
        json!({"kind":"resumed", "why":null, "detail":null})
    );
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_resumed_elsewhere_is_replaced() -> Result<()> {
    let ran = conversation(&["first", "second", "resumed", "fourth"]).await?;
    ran.completed("first", false, 1);
    ran.completed("second", true, 2);
    ran.completed("resumed", false, 1);
    // The new process read the added messages, so it can be kept.
    ran.completed("fourth", true, 2);
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_whose_transcript_cannot_be_checked_is_replaced() -> Result<()> {
    let ran = conversation(&["first", "unmatched", "gone"]).await?;
    ran.completed("first", false, 1);
    ran.completed("unmatched", false, 1);
    ran.completed("gone", false, 1);
    Ok(())
}

#[tokio::test]
async fn a_managed_claude_goes_on_after_a_stop_row() -> Result<()> {
    let ran = conversation(&["first", "stopped"]).await?;
    ran.completed("first", false, 1);
    ran.completed("stopped", true, 2);
    Ok(())
}

#[cfg(unix)]
fn refill_home(root: &FsPath, replace: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt;

    fn move_entries(from: &FsPath, to: &FsPath) -> Result<()> {
        for entry in fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>()? {
            fs::rename(entry.path(), to.join(entry.file_name()))?;
        }
        Ok(())
    }

    let identity = |path: &FsPath| -> Result<(u64, u64)> {
        let found = fs::metadata(path)?;
        Ok((found.dev(), found.ino()))
    };
    let file = transcript(root)?;
    let home = file.ancestors().nth(4).context("missing home")?;
    ensure!(
        home.parent() == Some(root.join("runner-state/work").as_path()),
        "unexpected home"
    );
    let rows = fs::read(&file)?;
    let (home_before, file_before) = (identity(home)?, identity(&file)?);
    let spare = root.join("spare-home");
    fs::create_dir(&spare)?;
    fs::set_permissions(&spare, fs::metadata(home)?.permissions())?;
    move_entries(home, &spare)?;
    if replace {
        fs::rename(home, root.join("old-home"))?;
        fs::rename(&spare, home)?;
    } else {
        move_entries(&spare, home)?;
        fs::remove_dir(&spare)?;
    }
    ensure!(
        (identity(home)? != home_before) == replace,
        "wrong home identity"
    );
    ensure!(
        transcript(root)? == file && identity(&file)? == file_before,
        "transcript moved"
    );
    ensure!(fs::read(&file)? == rows, "transcript changed");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_managed_claude_whose_folder_was_replaced_at_the_same_path_is_replaced() -> Result<()> {
    let ran = conversation(&["first", "refilled", "replaced", "fourth"]).await?;
    ran.completed("first", false, 1);
    ran.completed("refilled", true, 2);
    ran.completed("replaced", false, 1);
    ran.completed("fourth", true, 2);
    Ok(())
}
