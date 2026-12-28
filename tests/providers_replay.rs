//! Process-boundary contract checks. The pinned fixture checkout is data.
//! No fixture code is executed. Failures identify the first differing field,
//! never the contents of a prompt, provider reply or stdin frame.
#![cfg(unix)]
use runner_rust::providers::{Adapter, Effect, shell_fields};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn fixtures() -> Option<PathBuf> {
    let input = std::env::var_os("TICO_FIXTURES").map(PathBuf::from);
    assert!(
        input.is_some() || std::env::var_os("CI").is_none(),
        "CI must mount the pinned provider fixtures"
    );
    input
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).expect("provider fixture unavailable")
}

fn decode(text: &str) -> Value {
    serde_json::from_str(text).expect("provider fixture has an invalid JSON frame")
}

fn compare(label: &str, got: &Value, expected: &Value) {
    if got == expected {
        return;
    }
    match (got, expected) {
        (Value::Object(a), Value::Object(b)) => {
            for k in a.keys().chain(b.keys()) {
                assert!(
                    a.contains_key(k) && b.contains_key(k),
                    "{label} has mismatched field {k}"
                );
                compare(&format!("{label}.{k}"), &a[k], &b[k]);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (v, w)) in a.iter().zip(b).enumerate() {
                compare(&format!("{label}[{i}]"), v, w);
            }
            assert_eq!(a.len(), b.len(), "{label} length");
        }
        _ => panic!("{label} differs"),
    }
}

fn normalize_event(runtime: &str, transcript: &str, value: &mut Value) {
    let obj = value.as_object_mut().unwrap();
    for field in ["thread_id", "turn_id"] {
        if runtime != "codex" {
            obj.remove(field);
        } else if !transcript.is_empty()
            && obj[field]
                .as_str()
                .is_some_and(|s| !transcript.contains(&format!("\"{s}\"")))
        {
            obj.insert(field.to_owned(), json!("<runner>"));
        }
    }
}

fn normalize_input(runtime: &str, frame: &mut Value) {
    if runtime == "claude" {
        let field = if frame["type"] == "control_request" {
            "request_id"
        } else {
            "uuid"
        };
        assert!(
            frame[field]
                .as_str()
                .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok()),
            "invalid generated id"
        );
        frame.as_object_mut().unwrap().remove(field);
    } else if matches!(
        frame["method"].as_str(),
        Some("thread/start" | "thread/resume")
    ) {
        let params = frame["params"].as_object_mut().unwrap();
        params.remove("config");
        params.remove("cwd");
    }
}

#[derive(Default)]
struct Trace {
    writes: VecDeque<Value>,
    events: Vec<Value>,
    actions: VecDeque<Value>,
}

impl Trace {
    fn append(&mut self, runtime: &str, text: &str, effects: Vec<Effect>, adapter: &mut Adapter) {
        for effect in effects {
            match effect {
                Effect::Write(frame) => self.writes.push_back(frame),
                Effect::Event(mut ev) => {
                    if ev["kind"] == "thread_confirmed"
                        || ev.get("failed_tool").is_some()
                        || ev.get("stderr_tail").is_some()
                        || ev["process_exit"] == true
                    {
                        continue;
                    }
                    normalize_event(runtime, text, &mut ev);
                    self.events.push(ev);
                    while self
                        .actions
                        .front()
                        .is_some_and(|a| a["after_events"] == self.events.len())
                    {
                        let action = self.actions.pop_front().unwrap();
                        let (name, inputs) = if let Some(text) = action["steer"].as_str() {
                            ("steer", adapter.steer(text))
                        } else {
                            assert!(action["interrupt"] == true);
                            ("interrupt", adapter.interrupt())
                        };
                        self.events
                            .push(json!({"act":name,"ok":!inputs.is_empty()}));
                        self.append(runtime, text, inputs, adapter);
                    }
                }
                Effect::Close | Effect::Terminate => panic!("unexpected early process stop"),
            }
        }
    }
}

// A tiny fake reads stdin when the trace calls for a write and emits provider
// stdout one line at a time. Each invocation sees one spawn-to-exit interval.
const CLI: &str = r#"
import json, signal, sys, time
signal.alarm(20)
term = False
def received(*args):
    global term
    term = True
signal.signal(signal.SIGTERM, received)
with open(sys.argv[1], encoding='utf-8') as source:
    for line in source:
        rec = json.loads(line)
        if rec['dir'] == 'in':
            print(rec.get('line', json.dumps(rec.get('frame'))), flush=True)
        elif rec['dir'] == 'out':
            json.loads(sys.stdin.readline())
        elif rec['dir'] == 'close':
            if sys.stdin.readline():
                sys.exit(101)
        elif rec['dir'] == 'signal':
            print('ready', flush=True)
            while not term:
                time.sleep(0.005)
        elif rec['dir'] == 'exit':
            sys.stderr.write(rec.get('stderr', ''))
            sys.exit(rec['code'] % 256)
"#;

fn scenario(root: &Path, runtime: &str, name: &str) {
    let dir = root.join(runtime).join("replay").join(name);
    let input = decode(&read(&dir.join("input.json")));
    let output = decode(&read(&dir.join("output.json")));
    let raw = read(&dir.join("transcript.ndjson"));
    let mut adapter = Adapter::new(
        runtime,
        json!({"cli":input["cli"],"cwd":"/tmp/replay/work"}),
    )
    .unwrap();
    let rows: Vec<_> = raw.lines().map(decode).collect();
    let turns = input["turns"].as_array().unwrap();
    let mut groups = rows.split(|r| r["dir"] == "spawn");
    assert!(groups.next().unwrap().is_empty());
    let mut got = Vec::new();
    let work = tempfile::tempdir().unwrap();
    for (t, script) in groups.enumerate() {
        let turn = &turns[t];
        let mut trace = Trace {
            actions: turn["actions"]
                .as_array()
                .unwrap()
                .iter()
                .cloned()
                .collect(),
            ..Trace::default()
        };
        let file = work.path().join("playback.ndjson");
        fs::write(
            &file,
            script
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let mut child = Command::new("python3")
            .args(["-I", "-S", "-c", CLI])
            .arg(&file)
            .args(adapter.args())
            .current_dir(work.path())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let start = adapter.begin(turn["prompt"].as_str().unwrap());
        trace.append(runtime, &raw, start, &mut adapter);
        let mut stop = VecDeque::new();
        let mut exited = false;
        for (index, row) in script.iter().enumerate() {
            let effects = match row["dir"].as_str().unwrap() {
                "in" => {
                    let mut line = String::new();
                    assert!(
                        stdout.read_line(&mut line).unwrap() > 0,
                        "{name} missing stdout line {index}"
                    );
                    adapter.line(&line)
                }
                "out" => {
                    let mut frame = trace
                        .writes
                        .pop_front()
                        .unwrap_or_else(|| panic!("{name} missing write {index}"));
                    let mut expected = row["frame"].clone();
                    writeln!(stdin.as_mut().unwrap(), "{frame}").unwrap();
                    normalize_input(runtime, &mut frame);
                    normalize_input(runtime, &mut expected);
                    compare(&format!("{name} turn {t} write {index}"), &frame, &expected);
                    vec![]
                }
                "close" => {
                    stop = adapter.shutdown().into();
                    assert!(matches!(stop.pop_front(), Some(Effect::Close)));
                    drop(stdin.take());
                    vec![]
                }
                "signal" => {
                    assert!(
                        row["signal"] == "TERM"
                            && matches!(stop.pop_front(), Some(Effect::Terminate))
                    );
                    let mut ready = String::new();
                    stdout.read_line(&mut ready).unwrap();
                    assert!(ready == "ready\n", "missing synthetic signal boundary");
                    // SAFETY: the direct fake child has not yet been waited on.
                    assert_eq!(
                        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) },
                        0
                    );
                    vec![]
                }
                "exit" => {
                    let code = row["code"].as_i64().unwrap() as i32;
                    let mut stderr = String::new();
                    child
                        .stderr
                        .take()
                        .unwrap()
                        .read_to_string(&mut stderr)
                        .unwrap();
                    let status = child.wait().unwrap();
                    assert_eq!(
                        status.code(),
                        Some(code.rem_euclid(256)),
                        "{name} fake process exit"
                    );
                    exited = true;
                    adapter.exit(code, &stderr)
                }
                _ => panic!("unexpected replay boundary"),
            };
            trace.append(runtime, &raw, effects, &mut adapter);
        }
        assert!(
            exited && trace.actions.is_empty() && trace.writes.is_empty() && stop.is_empty(),
            "{name} unfinished replay"
        );
        assert!(!adapter.active(), "{name} did not terminate");
        got.push(trace.events);
    }
    assert_eq!(got.len(), turns.len());
    let after: Vec<_> = adapter
        .shutdown()
        .into_iter()
        .filter_map(|e| {
            if let Effect::Event(v) = e {
                Some(v)
            } else {
                None
            }
        })
        .collect();
    compare(name, &json!({"turns":got,"after":after}), &output);
}

macro_rules! replay {
    ($test:ident,$runtime:literal,$name:literal) => {
        #[test]
        fn $test() {
            if let Some(root) = fixtures() {
                scenario(&root, $runtime, $name);
            }
        }
    };
}

replay!(claude_answer, "claude", "turn");
replay!(claude_steer, "claude", "steer-mid-turn");
replay!(claude_background, "claude", "steer-during-background");
replay!(claude_stop, "claude", "interrupt-mid-tool");
replay!(claude_fallback, "claude", "fallback-replay");
replay!(claude_compaction, "claude", "compaction");
replay!(claude_subagent, "claude", "subagent");
replay!(claude_auth, "claude", "auth-expired");
replay!(codex_auth, "codex", "auth-rejected");
replay!(codex_limit, "codex", "limit-notice");

fn events(effects: Vec<Effect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|e| {
            if let Effect::Event(v) = e {
                Some(v)
            } else {
                None
            }
        })
        .collect()
}

fn snapshot(root: &Path, runtime: &str, case: &str) {
    let prefix = root.join(runtime).join(case);
    let mut expected = decode(&read(&prefix.with_extension("expected.json")));
    let mut adapter = Adapter::new(runtime, json!({})).unwrap();
    let start = adapter.begin("hello");
    let mut got = Vec::new();
    for effect in start {
        match effect {
            Effect::Event(event) => got.push(event),
            // The Pi RPC fake acknowledges the prompt before replaying the
            // older JSONL. A transcript's session header cannot confirm it.
            Effect::Write(frame) if runtime == "pi" => {
                assert!(frame["type"] == "prompt" && frame["message"] == "hello");
                got.extend(events(adapter.receive(json!({
                    "type":"response","command":"prompt","id":frame["id"],"success":true
                }))));
            }
            _ => {}
        }
    }
    let mut prompt_id = 0;
    if runtime == "antigravity" {
        for (id, result) in [
            (1, json!({"agentCapabilities":{}})),
            (2, json!({})),
            (3, json!({"sessionId":"sid"})),
        ] {
            for effect in adapter.receive(json!({"id":id,"result":result})) {
                if let Effect::Write(f) = effect
                    && f["method"] == "session/prompt"
                {
                    prompt_id = f["id"].as_u64().unwrap();
                }
            }
        }
        assert!(prompt_id > 0);
    }
    let before = chrono::Utc::now().timestamp();
    for row in read(&prefix.with_extension("jsonl")).lines() {
        let line = row
            .replace("@ID@", &prompt_id.to_string())
            .replace("@SID@", "sid");
        for effect in adapter.line(&line) {
            match effect {
                Effect::Event(v) => got.push(v),
                Effect::Write(v) if runtime == "antigravity" => match v["id"].as_i64() {
                    Some(97) => assert!(v["result"]["outcome"]["optionId"] == "once"),
                    Some(99) => assert!(v["result"]["outcome"]["optionId"] == "allow"),
                    Some(96) => assert!(v["result"]["outcome"]["outcome"] == "cancelled"),
                    _ => panic!("unexpected ACP write"),
                },
                _ => panic!("unexpected snapshot effect"),
            }
        }
    }
    if runtime == "pi" {
        got.extend(events(adapter.receive(json!({"type":"agent_settled"}))));
    }
    got.extend(events(adapter.exit(if case == "junk" { 1 } else { 0 }, "")));
    for value in &mut got {
        normalize_event(runtime, "", value);
        if runtime == "antigravity" && case == "quota" && value["kind"] == "turn_failed" {
            let stamp = value.as_object_mut().unwrap().remove("resets_at").unwrap();
            let reset = chrono::DateTime::parse_from_rfc3339(stamp.as_str().unwrap())
                .unwrap()
                .timestamp();
            assert!((before + 3600..=chrono::Utc::now().timestamp() + 3601).contains(&reset));
        }
    }
    // The older snapshots predate recovery labels and process reuse. Apply
    // the same additions to expectations as the pinned host fixture tests.
    for value in expected.as_array_mut().unwrap() {
        if runtime == "claude" && value["state"] == "active" {
            value["warm"] = json!(false);
            value["warm_miss"] = json!("not_reused");
        }
        if value["tool"] == "shell" || value["tool"] == "Bash" && value["status"] == "started" {
            value["outside_actions"] = json!([]);
            value["reads_only"] = json!(if runtime == "codex" {
                value["item_id"] != "c3"
            } else {
                matches!(value["summary"].as_str(), Some("cat" | "wc"))
            });
        }
    }
    compare(&format!("{runtime} {case}"), &json!(got), &expected);
}

#[test]
fn legacy_event_snapshots() {
    let Some(root) = fixtures() else { return };
    for (runtime, cases) in [
        (
            "claude",
            &["turn", "tools", "background", "limit", "session-limit"][..],
        ),
        ("codex", &["turn", "tools", "quota"][..]),
        ("pi", &["turn", "error"][..]),
        ("antigravity", &["turn", "question", "junk", "quota"][..]),
    ] {
        for case in cases {
            snapshot(&root, runtime, case);
        }
    }
}

#[test]
fn recovery_command_summaries() {
    let Some(root) = fixtures() else { return };
    let cases = decode(&read(&root.join("recovery-shell-events.json")));
    for (index, item) in cases.as_array().unwrap().iter().enumerate() {
        let labels = shell_fields(item["command"].as_str().unwrap());
        for provider in ["claude", "codex"] {
            for key in ["summary", "reads_only", "outside_actions"] {
                compare(
                    &format!("shell {index} {provider} {key}"),
                    &labels[key],
                    &item[provider][key],
                );
            }
        }
    }
}
