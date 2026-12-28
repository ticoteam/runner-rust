//! Process-boundary contract checks. The pinned fixture checkout is data.
//! No fixture code is executed. Failures identify differing protocol fields,
//! never the contents of a prompt, provider reply or stdin frame.
#![cfg(unix)]
use runner_rust::providers::{Adapter, Effect, shell_fields};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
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

#[derive(Default)]
struct Differences(Vec<String>);

impl Differences {
    fn compare(&mut self, path: &str, got: &Value, expected: &Value) {
        if got == expected {
            return;
        }
        match (got, expected) {
            (Value::Object(a), Value::Object(b)) => {
                // Raw keys can contain identities and text. Print only fixed wire
                // vocabulary. Compare the original keys even when labels coincide.
                for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                    let field = match key.as_str() {
                        "turns" | "after" | "params" | "result" | "method" | "input" | "output"
                        | "type" | "id" | "thread_id" | "turn_id" | "item_id" | "cwd"
                        | "config" | "usage" | "total" | "cached" | "requests" | "class"
                        | "code" | "auth_rejected" | "status" | "state" | "error" | "kind"
                        | "delta_kind" | "text" | "message" | "final" | "tool" | "name"
                        | "phase" | "summary" | "limit" | "capacity" | "reads_only"
                        | "outside_actions" | "exit_code" | "process_exit" | "outcome" | "warm"
                        | "warm_miss" | "provider" | "payload" | "diagnostic" | "retryable"
                        | "command" | "resets_at" | "model" | "role" | "content" | "turn"
                        | "thread" => key.as_str(),
                        _ => "<field>",
                    };
                    let next = format!("{path}.{field}");
                    match (a.get(key), b.get(key)) {
                        (Some(x), Some(y)) => self.compare(&next, x, y),
                        _ => self.0.push(next),
                    }
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                for (index, (x, y)) in a.iter().zip(b).enumerate() {
                    self.compare(&format!("{path}[{index}]"), x, y);
                }
                if a.len() != b.len() {
                    self.0.push(format!("{path}.length"));
                }
            }
            _ => self.0.push(path.to_owned()),
        }
    }

    fn verify(self) {
        assert!(self.0.is_empty(), "{} differs", self.0.join(" differs\n"));
    }
}

#[test]
fn report_all_paths_without_dynamic_keys_or_values() {
    let mut differences = Differences::default();
    differences.compare(
        "example",
        &json!({"turns":[{"class":"private-value","private-key":null},{}]}),
        &json!({"turns":[{"class":false,"another-private-key":null},{"auth_rejected":true},{}]}),
    );
    differences.0.sort();
    assert_eq!(
        differences.0,
        [
            "example.turns.length",
            "example.turns[0].<field>",
            "example.turns[0].<field>",
            "example.turns[0].class",
            "example.turns[1].auth_rejected"
        ]
    );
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

// Bind fresh identifiers in the expectation. Never drop fields from a write.
// Only the synthetic Pi exchanges contain a symbolic request ID.
fn check_write(
    differences: &mut Differences,
    runtime: &str,
    recorded: bool,
    label: &str,
    frame: &Value,
    mut expected: Value,
    ids: &mut HashSet<uuid::Uuid>,
) {
    let key = match (runtime, expected["type"].as_str()) {
        ("claude", Some("user")) => Some("uuid"),
        ("claude", Some("control_request")) => Some("request_id"),
        ("pi", Some("prompt")) if !recorded && expected["id"] == "@REQUEST@" => Some("id"),
        _ => None,
    };
    if let Some(key) = key {
        assert!(expected[key].is_string(), "{label} missing reference id");
        let text = frame[key].as_str().expect("missing generated id");
        let id = uuid::Uuid::parse_str(text).expect("invalid generated id");
        assert!(id.get_version_num() == 4 && id.to_string() == text);
        assert!(ids.insert(id), "{label} reused generated id");
        expected[key] = frame[key].clone();
    }
    if recorded
        && runtime == "codex"
        && matches!(
            expected["method"].as_str(),
            Some("thread/start" | "thread/resume")
        )
    {
        let params = &frame["params"];
        assert!(params["config"].is_object() && params["cwd"].is_string());
        for key in ["config", "cwd"] {
            assert!(expected["params"].get(key).is_some());
            expected["params"][key] = params[key].clone();
        }
    }
    differences.compare(label, frame, &expected);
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
                    // Failed call details go to the separate diagnostic queue.
                    // The pinned Codex Python projection excludes them too.
                    // tests/codex_diagnostics.rs checks their exact shape and order.
                    if (runtime == "codex" || !text.is_empty()) && ev.get("failed_tool").is_some()
                        || !text.is_empty()
                            && (ev["kind"] == "thread_confirmed"
                                || ev.get("stderr_tail").is_some()
                                || ev["process_exit"] == true)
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
bindings = {}
def received(*args):
    global term
    term = True
signal.signal(signal.SIGTERM, received)
with open('playback.ndjson', encoding='utf-8') as source, open('received.ndjson', 'w') as sent:
    for line in source:
        rec = json.loads(line)
        if rec['dir'] == 'in':
            reply = rec.get('line', json.dumps(rec.get('frame')))
            for old, new in bindings.items():
                reply = reply.replace(json.dumps(old), json.dumps(new))
            print(reply, flush=True)
        elif rec['dir'] == 'out':
            raw = sys.stdin.readline()
            actual = json.loads(raw)
            sent.write(raw)
            expected = rec['frame']
            for key in ('uuid', 'request_id', 'id'):
                if key in expected and (key != 'id' or expected[key] == '@REQUEST@'):
                    bindings[expected[key]] = actual[key]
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
    assert!(input["harness"] == runtime);
    let output = decode(&read(&dir.join("output.json")));
    let raw = read(&dir.join("transcript.ndjson"));
    let mut adapter = Adapter::new(
        runtime,
        json!({"cli":input["cli"],"cwd":"/tmp/replay/work"}),
    )
    .unwrap();
    let rows: Vec<_> = raw.lines().map(decode).collect();
    let mut differences = Differences::default();
    let got = play(
        &mut differences,
        runtime,
        name,
        &mut adapter,
        &rows,
        &input,
        &raw,
    );
    differences.compare(name, &got, &output);
    differences.verify();
}

fn play(
    differences: &mut Differences,
    runtime: &str,
    name: &str,
    adapter: &mut Adapter,
    rows: &[Value],
    input: &Value,
    transcript: &str,
) -> Value {
    let turns = input["turns"].as_array().unwrap();
    let mut groups = rows.split(|r| r["dir"] == "spawn");
    assert!(groups.next().unwrap().is_empty());
    let mut ids = HashSet::new();
    let mut got = Vec::new();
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
        let work = tempfile::tempdir().unwrap();
        fs::write(
            work.path().join("playback.ndjson"),
            script
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let mut child = Command::new("python3")
            .args(["-I", "-S", "-c", CLI])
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
        trace.append(runtime, transcript, start, adapter);
        let mut stop = VecDeque::new();
        let mut exited = false;
        for (index, row) in script.iter().enumerate() {
            // Recorded stdout may already be in flight when an action fires.
            // Synthetic exchanges have a strict request/response boundary.
            if transcript.is_empty() && row["dir"] != "out" {
                assert!(trace.writes.is_empty(), "{name} early write before {index}");
            }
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
                    let frame = trace
                        .writes
                        .pop_front()
                        .unwrap_or_else(|| panic!("{name} missing write {index}"));
                    writeln!(stdin.as_mut().unwrap(), "{frame}").unwrap();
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
                    assert!(stdout.fill_buf().unwrap().is_empty(), "extra provider data");
                    assert!(stderr == row["stderr"].as_str().unwrap_or_default());
                    exited = true;
                    adapter.exit(code, &stderr)
                }
                _ => panic!("unexpected replay boundary"),
            };
            trace.append(runtime, transcript, effects, adapter);
        }
        assert!(
            exited && trace.actions.is_empty() && trace.writes.is_empty() && stop.is_empty(),
            "{name} unfinished replay"
        );
        assert!(!adapter.active(), "{name} did not terminate");
        let received = read(&work.path().join("received.ndjson"));
        let mut lines = received.lines();
        for (index, row) in script.iter().enumerate().filter(|(_, r)| r["dir"] == "out") {
            let actual = decode(lines.next().expect("missing fake stdin frame"));
            check_write(
                differences,
                runtime,
                !transcript.is_empty(),
                &format!("{name} turn {t} write {index}"),
                &actual,
                row["frame"].clone(),
                &mut ids,
            );
        }
        assert!(lines.next().is_none(), "extra fake stdin frame");
        got.push(trace.events);
    }
    assert_eq!(got.len(), turns.len());
    let mut after = Vec::new();
    for effect in adapter.shutdown() {
        match effect {
            Effect::Event(mut event) => {
                normalize_event(runtime, transcript, &mut event);
                after.push(event);
            }
            Effect::Write(_) => panic!("write after process exit"),
            Effect::Close | Effect::Terminate => {}
        }
    }
    json!({"turns":got,"after":after})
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

#[test]
fn recorded_corpus_has_no_unlisted_sessions() {
    let Some(root) = fixtures() else { return };
    let mut transcripts = 0;
    let mut snapshots = 0;
    for provider in ["claude", "codex", "antigravity", "pi"] {
        let dir = root.join(provider);
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                assert!(path.with_extension("expected.json").is_file());
                snapshots += 1;
            }
        }
        if dir.join("replay").is_dir() {
            for entry in fs::read_dir(dir.join("replay")).unwrap() {
                let case = entry.unwrap().path();
                if case.is_dir() {
                    assert!(case.join("transcript.ndjson").is_file());
                    transcripts += 1;
                }
            }
        }
    }
    // The named tests open each member. Additions also require a named test.
    assert_eq!((transcripts, snapshots), (10, 14));
}

// Legacy JSONL files specify stdout and events only. Supply independent
// synthetic request/reply expectations around them, without recording data
// from the adapter under test.
fn snapshot_open(runtime: &str, case: &str) -> Vec<Value> {
    let send = |frame: Value| json!({"dir":"out","frame":frame});
    let rpc = |id: u64, method: &str, params: Value| {
        send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
    };
    let reply = |id: u64, result: Value| json!({"dir":"in","frame":{"jsonrpc":"2.0","id":id,"result":result}});
    match runtime {
        "pi" => vec![
            send(json!({"id":"@REQUEST@","type":"prompt","message":"hello"})),
            json!({"dir":"in","frame":{
                "type":"response","command":"prompt","id":"@REQUEST@","success":true
            }}),
        ],
        "antigravity" => vec![
            rpc(
                1,
                "initialize",
                json!({"protocolVersion":1,
                    "clientCapabilities":{"terminal":false,"fs":{"readTextFile":false,"writeTextFile":false}},
                    "clientInfo":{"name":"tico","title":"Tico","version":env!("CARGO_PKG_VERSION")}
                }),
            ),
            reply(1, json!({"agentCapabilities":{}})),
            rpc(2, "authenticate", json!({"methodId":"oauth-personal"})),
            reply(2, json!({})),
            rpc(3, "session/new", json!({"cwd":".","mcpServers":[]})),
            reply(3, json!({"sessionId":"sid"})),
            rpc(
                4,
                "session/prompt",
                json!({"sessionId":"sid","prompt":[{"type":"text","text":"hello"}]}),
            ),
        ],
        "claude" => vec![send(json!({
            "type":"user","uuid":"@MESSAGE@",
            "message":{"role":"user","content":[{"type":"text","text":"hello"}]}
        }))],
        "codex" => {
            let thread = if case == "quota" { "thr_q" } else { "thr_1" };
            let policy = json!({"granular":{
                "mcp_elicitations":true,"request_permissions":false,"rules":false,
                "sandbox_approval":false,"skill_approval":false
            }});
            vec![
                rpc(
                    1,
                    "initialize",
                    json!({
                        "clientInfo":{"name":"tico-keeper","title":"Tico keeper","version":"0.1"},
                        "capabilities":{"experimentalApi":true,"optOutNotificationMethods":["turn/diff/updated"]}
                    }),
                ),
                reply(1, json!({})),
                send(json!({"jsonrpc":"2.0","method":"initialized","params":{}})),
                rpc(
                    2,
                    "thread/start",
                    json!({
                        "approvalPolicy":policy,"approvalsReviewer":"user","sandbox":"danger-full-access",
                        "cwd":".","config":{"features.memories":false,"model_auto_compact_token_limit":250000,
                        "shell_environment_policy":{"inherit":"core","set":{}}}
                    }),
                ),
                reply(2, json!({"thread":{"id":thread}})),
                rpc(
                    3,
                    "turn/start",
                    json!({
                        "threadId":thread,"input":[{"type":"text","text":"hello"}],
                        "approvalPolicy":policy,"approvalsReviewer":"user","summary":"auto",
                        "sandboxPolicy":{"type":"dangerFullAccess"}
                    }),
                ),
                reply(3, json!({"turn":{"id":"turn_1"}})),
            ]
        }
        _ => unreachable!(),
    }
}

fn snapshot_rows(runtime: &str, case: &str, prefix: &Path) -> Vec<Value> {
    let mut rows = vec![json!({"dir":"spawn"})];
    rows.extend(snapshot_open(runtime, case));
    for row in read(&prefix.with_extension("jsonl")).lines() {
        let line = row.replace("@ID@", "4").replace("@SID@", "sid");
        rows.push(json!({"dir":"in","line":line}));
        if runtime == "antigravity" && case != "junk" {
            let msg = decode(&line);
            if msg["method"] == "session/request_permission" {
                let outcome = match msg["id"].as_u64() {
                    Some(99) => json!({"outcome":"selected","optionId":"allow"}),
                    Some(97) => json!({"outcome":"selected","optionId":"once"}),
                    Some(96) => json!({"outcome":"cancelled"}),
                    _ => panic!("unknown permission request"),
                };
                rows.push(json!({"dir":"out","frame":{
                    "jsonrpc":"2.0","id":msg["id"],"result":{"outcome":outcome}
                }}));
            }
        }
    }
    if runtime == "pi" {
        rows.push(json!({"dir":"in","frame":{"type":"agent_settled"}}));
    }
    if case == "junk" {
        let stderr = read(&prefix.with_extension("stderr"));
        rows.push(json!({"dir":"exit","code":1,"stderr":stderr}));
    } else {
        rows.push(json!({"dir":"close"}));
        if runtime != "claude" {
            rows.push(json!({"dir":"signal","signal":"TERM"}));
        }
        rows.push(json!({"dir":"exit","code":0}));
    }
    rows
}

fn snapshot(differences: &mut Differences, root: &Path, runtime: &str, case: &str) {
    let prefix = root.join(runtime).join(case);
    let mut expected = decode(&read(&prefix.with_extension("expected.json")));
    let mut adapter = Adapter::new(runtime, json!({})).unwrap();
    let rows = snapshot_rows(runtime, case, &prefix);
    let input = json!({"turns":[{"prompt":"hello","actions":[]}]});
    let before = chrono::Utc::now().timestamp();
    let label = format!("{runtime} {case}");
    let mut got = play(
        differences,
        runtime,
        &label,
        &mut adapter,
        &rows,
        &input,
        "",
    );
    for value in got["turns"][0].as_array_mut().unwrap() {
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
    differences.compare(&label, &got, &json!({"turns":[expected],"after":[]}));
}

#[test]
fn legacy_event_snapshots() {
    let Some(root) = fixtures() else { return };
    let mut differences = Differences::default();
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
            snapshot(&mut differences, &root, runtime, case);
        }
    }
    differences.verify();
}

#[test]
fn pi_tool_then_limit_preserves_both_tool_boundaries() {
    let Some(root) = fixtures() else { return };
    let rows = snapshot_rows("pi", "tool-limit", &root.join("pi_tool_then_limit"));
    let mut adapter = Adapter::new("pi", json!({})).unwrap();
    let input = json!({"turns":[{"prompt":"hello","actions":[]}]});
    let mut differences = Differences::default();
    let got = play(
        &mut differences,
        "pi",
        "tool-limit",
        &mut adapter,
        &rows,
        &input,
        "",
    );
    let mut expected = decode(&read(&root.join("pi/error.expected.json")));
    let events = expected.as_array_mut().unwrap();
    for (index, phase) in ["tool_execution_start", "tool_execution_end"]
        .into_iter()
        .enumerate()
    {
        events.insert(
            index + 2,
            json!({"kind":"tool","name":"bash","tool":"bash","phase":phase}),
        );
    }
    differences.compare("tool-limit", &got, &json!({"turns":[expected],"after":[]}));
    differences.verify();
}

#[test]
fn failed_tools_keep_success_and_failure_order() {
    let Some(root) = fixtures() else { return };
    for runtime in ["claude", "codex"] {
        let prefix = root.join(runtime).join("failed-tools/stream");
        let rows = snapshot_rows(runtime, "failed-tools", &prefix);
        let mut adapter = Adapter::new(runtime, json!({})).unwrap();
        let input = json!({"turns":[{"prompt":"hello","actions":[]}]});
        let mut differences = Differences::default();
        let got = play(
            &mut differences,
            runtime,
            "failed-tools",
            &mut adapter,
            &rows,
            &input,
            "",
        );
        differences.verify();
        let tools: Vec<_> = got["turns"][0]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "tool")
            .collect();
        assert_eq!(tools.len(), 6);
        for (pair, status) in tools
            .as_chunks::<2>()
            .0
            .iter()
            .zip(["completed", "failed", "failed"])
        {
            assert!(pair[0]["item_id"].is_string());
            assert!(pair[0]["item_id"] == pair[1]["item_id"]);
            assert!(pair[0]["status"] == "started" && pair[1]["status"] == status);
            for event in pair {
                assert!(event.get("command").is_none() && event.get("output").is_none());
            }
        }
    }
}

#[test]
#[should_panic(expected = "turn.params.cwd differs")]
fn codex_turn_cwd_is_not_a_thread_setting() {
    let mut differences = Differences::default();
    check_write(
        &mut differences,
        "codex",
        true,
        "turn",
        &json!({"method":"turn/start","params":{"cwd":"different"}}),
        json!({"method":"turn/start","params":{"cwd":"original"}}),
        &mut HashSet::new(),
    );
    differences.verify();
}

#[test]
#[should_panic(expected = "permission.<field> differs")]
fn permission_reply_cannot_add_fields() {
    let expected = json!({"jsonrpc":"2.0","id":96,"result":{"outcome":{"outcome":"cancelled"}}});
    let mut got = expected.clone();
    got["extra"] = json!(true);
    let mut differences = Differences::default();
    check_write(
        &mut differences,
        "antigravity",
        false,
        "permission",
        &got,
        expected,
        &mut HashSet::new(),
    );
    differences.verify();
}

#[test]
fn recovery_command_summaries() {
    let Some(root) = fixtures() else { return };
    let mut differences = Differences::default();
    let cases = decode(&read(&root.join("recovery-shell-events.json")));
    for (index, item) in cases.as_array().unwrap().iter().enumerate() {
        let labels = shell_fields(item["command"].as_str().unwrap());
        for provider in ["claude", "codex"] {
            for key in ["summary", "reads_only", "outside_actions"] {
                differences.compare(
                    &format!("shell {index} {provider} {key}"),
                    &labels[key],
                    &item[provider][key],
                );
            }
        }
    }
    differences.verify();
}
