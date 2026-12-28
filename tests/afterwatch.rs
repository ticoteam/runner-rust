//! Reports for commands that outlive their turn, over a real loopback hub.
//! No test starts, inspects or signals a process.
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use runner_rust::{
    hub::Hub,
    turn::afterwatch::{COMMANDS, Watch},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, time::Instant};

const MARKER: &str = "paper-boat-canary";
const DATABASE: &str = "afterwatch.sqlite";

#[derive(Clone, Debug, PartialEq)]
struct Sent {
    path: String,
    key: String,
    body: Value,
}

#[derive(Default)]
struct Log {
    /// Statuses to answer with. An empty queue accepts.
    replies: VecDeque<u16>,
    sent: Vec<Sent>,
}

type Shared = Arc<Mutex<Log>>;

async fn receive(
    State(log): State<Shared>,
    Path((id, operation)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut log = log.lock().unwrap();
    log.sent.push(Sent {
        path: format!("{id}/{operation}"),
        key: headers["idempotency-key"].to_str().unwrap().to_owned(),
        body,
    });
    let status = StatusCode::from_u16(log.replies.pop_front().unwrap_or(200)).unwrap();
    let answer = if status.is_success() {
        json!({"woke":true})
    } else {
        json!({"error":{"code":"fixture","detail":"Synthetic refusal"}})
    };
    (status, Json(answer))
}

struct Lab {
    root: tempfile::TempDir,
    hub: Hub,
    log: Shared,
}

impl Lab {
    async fn new(replies: &[u16]) -> Result<Self> {
        let log = Shared::default();
        log.lock().unwrap().replies.extend(replies);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
        let app = Router::new()
            .route("/api/v2/attempts/{id}/{operation}", post(receive))
            .with_state(log.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            root: tempfile::tempdir()?,
            hub,
            log,
        })
    }

    fn open(&self) -> Result<Watch> {
        Watch::open(self.root.path(), self.hub.clone())
    }

    fn sent(&self) -> Vec<Sent> {
        self.log.lock().unwrap().sent.clone()
    }

    /// Call with no watch open.
    fn stored(&self, text: &str) -> Result<bool> {
        let bytes = fs::read(self.root.path().join(DATABASE))?;
        Ok(bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes()))
    }
}

fn attempt(id: &str) -> Value {
    json!({"id":id,"bot":"guide","config":{"runtime":"claude","env":{"SAMPLE":MARKER}}})
}

fn shell(task: &str, description: &str) -> Value {
    json!({"task_id":task,"description":description,"pid":1,
        "output_file":format!("/nonexistent/tasks/{task}.output")})
}

fn record(shells: &[Value]) -> Value {
    json!({"kept":shells,"status_file":null,"stopped":[]})
}

fn suite() -> Value {
    record(&[shell("s", "Suite")])
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(3600)
}

#[tokio::test]
async fn one_masked_report_follows_the_last_command() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let watch = lab.open()?;
    assert!(!watch.busy());
    let mut checks = shell("checks", "Watch the checks");
    checks["ci_watch"] = json!({"pr":958});
    let deploy = shell("deploy", &format!("Deploy with {MARKER}"));
    watch.keep(&attempt("a1"), "thread", record(&[deploy, checks]), later())?;

    // The last command listed ends first.
    watch.finished("a1", "checks", 1, "2 failed\n")?;
    watch.tick().await?;
    assert!(lab.sent().is_empty());
    assert!(watch.busy());

    watch.finished("a1", "deploy", 0, &format!("token={MARKER}\n12 passed\n"))?;
    // A repeated result does not replace the first.
    watch.finished("a1", "deploy", 7, "again")?;
    assert!(watch.busy());
    watch.clone().tick().await?;
    watch.tick().await?;
    assert!(!watch.busy());
    assert_eq!(
        lab.sent(),
        [Sent {
            path: "a1/background-done".into(),
            key: "background-done:a1".into(),
            body: json!({"commands":[
                {"description":"Deploy with [redacted]","exit":0,"killed":false,
                 "ci_watch":null,"tail":"token=[redacted]\n12 passed\n"},
                {"description":"Watch the checks","exit":1,"killed":false,
                 "ci_watch":{"pr":958},"tail":"2 failed\n"}
            ]}),
        }]
    );
    Ok(())
}

#[tokio::test]
async fn a_restart_reports_unfinished_commands_as_interrupted_without_output() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let watch = lab.open()?;
    let shells = [
        shell("done", "Finished check"),
        shell("open", &format!("Deploy with {MARKER}")),
    ];
    watch.keep(&attempt("a1"), "thread", record(&shells), later())?;
    watch.finished("a1", "done", 0, &format!("{MARKER} passed"))?;
    // A second owner would interrupt commands that still run.
    assert!(lab.open().is_err());
    drop(watch);
    assert!(!lab.stored(MARKER)?);

    let watch = lab.open()?;
    assert!(watch.busy());
    // The old process is no longer this runner's to describe.
    watch.finished("a1", "open", 0, MARKER)?;
    watch.tick().await?;
    watch.tick().await?;
    assert!(!watch.busy());
    let sent = lab.sent();
    assert_eq!(sent.len(), 1);
    let commands = &sent[0].body["commands"];
    assert_eq!(commands[0]["exit"], 0);
    assert_eq!(commands[0]["tail"], "[redacted] passed");
    assert_eq!(commands[1]["description"], "Deploy with [redacted]");
    assert!(commands[1]["exit"].is_null());
    assert_eq!(commands[1]["killed"], false);
    let tail = commands[1]["tail"].as_str().context("missing tail")?;
    assert!(tail.starts_with("[interrupted:") && tail.contains("withheld"));
    Ok(())
}

#[tokio::test]
async fn only_a_signal_after_the_limit_counts_as_stopped_by_it() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let watch = lab.open()?;
    let shells = [shell("signal", "Suite"), shell("exit", "Lint")];
    for (id, until) in [("late", Instant::now()), ("early", later())] {
        watch.keep(&attempt(id), "thread", record(&shells), until)?;
        watch.finished(id, "signal", -9, "partial")?;
        watch.finished(id, "exit", 0, "clean")?;
    }
    watch.tick().await?;
    let seen: Vec<_> = lab
        .sent()
        .iter()
        .map(|sent| {
            let row = |n: usize| {
                let command = &sent.body["commands"][n];
                (command["exit"].clone(), command["killed"].clone())
            };
            (sent.path.clone(), row(0), row(1))
        })
        .collect();
    let row = |exit: i64, killed: bool| (json!(exit), json!(killed));
    assert_eq!(
        seen,
        [
            (
                "late/background-done".to_owned(),
                row(-9, true),
                row(0, false)
            ),
            (
                "early/background-done".to_owned(),
                row(-9, false),
                row(0, false)
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_next_prompt_names_only_masked_commands_that_still_run() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let watch = lab.open()?;
    let shells = [
        shell("open", &format!("Deploy with {MARKER}")),
        shell("done", "Finished check"),
    ];
    watch.keep(&attempt("a1"), "thread", record(&shells), later())?;
    watch.finished("a1", "done", 0, "")?;
    let note = watch.note("guide", "thread")?.context("missing note")?;
    assert!(note.contains("\"Deploy with [redacted]\" (since "));
    assert!(note.contains("Do not start them again"));
    assert!(!note.contains(MARKER) && !note.contains("Finished check"));
    assert_eq!(watch.note("guide", "other")?, None);
    assert_eq!(watch.note("other", "thread")?, None);
    drop(watch);
    // An interrupted command must not be described as running.
    assert_eq!(lab.open()?.note("guide", "thread")?, None);
    Ok(())
}

#[tokio::test]
async fn an_unsent_report_is_repeated_exactly_even_after_a_restart() -> Result<()> {
    let lab = Lab::new(&[503, 429]).await?;
    let watch = lab.open()?;
    watch.keep(&attempt("a1"), "thread", suite(), later())?;
    watch.finished("a1", "s", 0, "12 passed")?;
    watch.tick().await?;
    assert!(watch.busy());
    watch.tick().await?;
    drop(watch);
    let watch = lab.open()?;
    assert!(watch.busy());
    watch.tick().await?;
    assert!(!watch.busy());
    let sent = lab.sent();
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|one| *one == sent[0]));
    assert_eq!(sent[0].body["commands"][0]["tail"], "12 passed");
    Ok(())
}

#[tokio::test]
async fn a_refused_report_is_dropped_and_the_next_turn_is_still_sent() -> Result<()> {
    let lab = Lab::new(&[422]).await?;
    let watch = lab.open()?;
    for id in ["refused", "next"] {
        watch.keep(&attempt(id), "thread", suite(), later())?;
        watch.finished(id, "s", 0, "distinct output")?;
    }
    watch.tick().await?;
    watch.tick().await?;
    assert!(!watch.busy());
    let paths: Vec<_> = lab.sent().into_iter().map(|sent| sent.path).collect();
    assert_eq!(paths, ["refused/background-done", "next/background-done"]);
    drop(watch);

    assert!(!lab.stored("distinct output")?);
    let db = Connection::open(lab.root.path().join(DATABASE))?;
    let (id, status): (String, i64) = db.query_row("SELECT id,refused FROM turns", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    assert_eq!((id.as_str(), u16::try_from(status)?), ("refused", 422));
    Ok(())
}

#[tokio::test]
async fn a_record_never_leads_to_its_process_file_or_command() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let watch = lab.open()?;
    // Following either value would kill this test or upload the file.
    let output = lab.root.path().join("s.output");
    fs::write(&output, "unread file")?;
    let status = lab.root.path().join("status");
    fs::write(&status, format!("{} 3\n", std::process::id()))?;
    let mut row = shell("s", "Suite");
    row["pid"] = json!(std::process::id());
    row["output_file"] = json!(output);
    row["command"] = json!("unstored command");
    let kept = json!({"kept":[row],"status_file":status,"stopped":[std::process::id()]});
    watch.keep(&attempt("a1"), "thread", kept, Instant::now())?;
    watch.tick().await?;
    assert!(watch.busy() && lab.sent().is_empty());
    drop(watch);
    for text in ["unstored command", "s.output", "unread file"] {
        assert!(!lab.stored(text)?, "{text}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = fs::metadata(lab.root.path().join(DATABASE))?;
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    let watch = lab.open()?;
    watch.tick().await?;
    let sent = lab.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].body["commands"][0]["exit"].is_null());
    assert!(!sent[0].body.to_string().contains("unread file"));
    assert_eq!(fs::read_to_string(&output)?, "unread file");
    assert!(status.exists());
    Ok(())
}

#[tokio::test]
async fn invalid_records_watch_nothing_and_reports_fit_the_hub() -> Result<()> {
    let lab = Lab::new(&[]).await?;
    let watch = lab.open()?;
    let many: Vec<_> = (0..=COMMANDS)
        .map(|n| shell(&format!("s{n}"), "Suite"))
        .collect();
    for (id, bad) in [
        ("a1", json!({})),
        ("a1", record(&many)),
        ("a1", record(&[shell("same", "One"), shell("same", "Two")])),
        ("a1", record(&[shell("named", "One"), shell("", "Two")])),
        ("../a1", suite()),
    ] {
        assert!(watch.keep(&attempt(id), "thread", bad, later()).is_err());
        assert!(!watch.busy());
    }
    watch.keep(&attempt("a1"), "thread", record(&[]), later())?;
    assert!(!watch.busy());

    let long = shell("s0", &"é".repeat(400));
    let shells: Vec<_> = std::iter::once(long)
        .chain(many.into_iter().skip(1).take(COMMANDS - 1))
        .collect();
    watch.keep(&attempt("a1"), "thread", record(&shells), later())?;
    // One turn is watched once.
    let again = watch.keep(&attempt("a1"), "thread", suite(), later());
    assert!(again.is_err());
    assert!(watch.finished("a1", "other", 0, "").is_err());
    assert!(watch.finished("a2", "s0", 0, "").is_err());

    // The marker crosses the point where the output is cut.
    let output = format!("{MARKER}{}", "é".repeat(1995));
    watch.finished("a1", "s0", 70_000, &output)?;
    for n in 1..COMMANDS {
        watch.finished("a1", &format!("s{n}"), 0, "")?;
    }
    watch.tick().await?;
    let sent = lab.sent();
    let commands = sent[0].body["commands"]
        .as_array()
        .context("missing commands")?;
    assert_eq!(commands.len(), COMMANDS);
    assert_eq!(commands[0]["description"], "é".repeat(300));
    assert!(commands[0]["exit"].is_null());
    assert_eq!(commands[0]["tail"], format!("cted]{}", "é".repeat(1995)));
    Ok(())
}
