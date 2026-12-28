//! Standing instructions, skill roots and refused releases on synthetic
//! JSON-RPC exchanges. No process is started and no state is kept.
use runner_rust::providers::{Adapter, Effect};
use serde_json::{Value, json};

const RETAINS: &str = "tico-keeper/0.172.0 (Linux)";
const THREAD: &str = "thread";

fn frame(batch: &[Effect]) -> Value {
    let Some(Effect::Write(frame)) = batch.last() else {
        panic!("expected a request, got {batch:?}")
    };
    frame.clone()
}

fn events(batch: &[Effect]) -> Vec<Value> {
    batch
        .iter()
        .filter_map(|effect| match effect {
            Effect::Event(row) => Some(row.clone()),
            _ => None,
        })
        .collect()
}

fn answer(host: &mut Adapter, request: &Value, result: Value) -> Vec<Effect> {
    host.receive(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
}

/// Complete the handshake begun by a cold process. Returns turn/start.
fn connect(host: &mut Adapter, opening: Vec<Effect>, agent: &str) -> Value {
    let request = frame(&opening);
    assert_eq!(request["method"], "initialize");
    let request = frame(&answer(host, &request, json!({"userAgent":agent})));
    let start = frame(&answer(host, &request, json!({"thread":{"id":THREAD}})));
    assert_eq!(start["method"], "turn/start");
    start
}

fn complete(host: &mut Adapter, request: &Value, turn: &str) {
    answer(host, request, json!({"turn":{"id":turn}}));
    host.receive(
        json!({"method":"turn/completed","params":{"threadId":THREAD,
        "turn":{"id":turn,"status":"completed"}}}),
    );
    assert!(!host.active());
}

fn codex(settings: Value) -> Adapter {
    Adapter::new("codex", settings).unwrap()
}

fn owned(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

fn text(start: &Value) -> &str {
    start["params"]["input"][0]["text"].as_str().unwrap()
}

fn values(start: &Value) -> Vec<(String, String)> {
    let context = start["params"]["additionalContext"].as_object().unwrap();
    context
        .iter()
        .map(|(key, entry)| {
            assert_eq!(entry["kind"], "application");
            assert_eq!(entry.as_object().unwrap().len(), 2);
            (key.clone(), entry["value"].as_str().unwrap().to_owned())
        })
        .collect()
}

#[test]
fn only_a_retaining_release_takes_instructions_out_of_the_prompt() {
    let long = "é".repeat(2500) + "\n" + &"rule ".repeat(1500);
    let lines = owned(&["Act as a synthetic teammate.", &long]);
    let standing = lines.join("\n\n");
    let prompt = format!("{standing}\n\nQuestion");
    for (agent, retained) in [
        ("tico-keeper/0.172.0 (Linux; x86_64) unknown", true),
        ("tico-keeper/0.171.0", true),
        ("tico-keeper/0.171.0-alpha.2", true),
        ("tico-keeper/1.0.0", true),
        ("tico-keeper/0.170.2 (Linux)", false),
        ("tico-keeper/next", false),
        ("tico-keeper/1", false),
        ("0.172.0", false),
        ("", false),
    ] {
        let mut host = codex(json!({}));
        let batch = host.begin_codex(&prompt, &lines);
        let start = connect(&mut host, batch, agent);
        if !retained {
            assert!(start["params"].get("additionalContext").is_none());
            assert_eq!(text(&start), prompt, "{agent}");
            continue;
        }
        assert_eq!(text(&start), "Question", "{agent}");
        let entries = values(&start);
        assert!(entries.len() >= 3);
        assert!(entries.iter().all(|(_, value)| value.len() <= 4000));
        let joined: String = entries.into_iter().map(|(_, value)| value).collect();
        assert_eq!(joined, standing);
    }
}

#[test]
fn entries_end_at_a_paragraph_then_a_line_then_a_character() {
    let sizes = |standing: &str| -> Vec<(String, usize)> {
        let mut host = codex(json!({}));
        let batch = host.begin_codex(&format!("{standing}\n\nQuestion"), &owned(&[standing]));
        let start = connect(&mut host, batch, RETAINS);
        let entries = values(&start);
        let joined: String = entries.iter().map(|(_, value)| value.as_str()).collect();
        assert_eq!(joined, standing);
        entries
            .into_iter()
            .map(|(key, value)| (key, value.len()))
            .collect()
    };
    let key = |n: &str| format!("tico_instructions_{n}");
    let mixed = format!(
        "{}\n\n{}\n{}",
        "a".repeat(10),
        "b".repeat(20),
        "c".repeat(4000)
    );
    assert_eq!(
        sizes(&mixed),
        [(key("01"), 12), (key("02"), 21), (key("03"), 4000)]
    );
    assert_eq!(
        sizes(&format!("a{}", "é".repeat(2000))),
        [(key("01"), 3999), (key("02"), 2)]
    );
    let many = sizes(&"x".repeat(400_000));
    assert_eq!(many.len(), 100);
    assert_eq!(many[0].0, key("001"));
    assert_eq!(many[99].0, key("100"));
}

#[test]
fn cached_instructions_follow_the_attempt_and_the_running_release() {
    let lines = owned(&["Act as a synthetic teammate."]);
    let prompt = |question: &str| format!("{}\n\n{question}", lines[0]);
    let mut host = codex(json!({}));

    let batch = host.begin_codex(&prompt("One"), &lines);
    let start = connect(&mut host, batch, RETAINS);
    let context = start["params"]["additionalContext"].clone();
    assert!(context.is_object());
    complete(&mut host, &start, "one");

    // Input queued during an attempt runs under the same instructions.
    let start = frame(&host.begin_followup("Queued"));
    assert_eq!(text(&start), "Queued");
    assert_eq!(start["params"]["additionalContext"], context);
    complete(&mut host, &start, "queued");

    // The next attempt has none.
    let start = frame(&host.begin_codex("Two", &[]));
    assert_eq!(text(&start), "Two");
    assert!(start["params"].get("additionalContext").is_none());
    complete(&mut host, &start, "two");

    let start = frame(&host.begin_codex(&prompt("Three"), &lines));
    assert_eq!(text(&start), "Three");
    assert_eq!(start["params"]["additionalContext"], context);
    complete(&mut host, &start, "three");

    // A replacement process reports for itself, first an older release and
    // then one that retains context again.
    host.exit(0, "");
    let batch = host.begin_codex(&prompt("Four"), &lines);
    let start = connect(&mut host, batch, "tico-keeper/0.170.0 (Linux)");
    assert_eq!(text(&start), prompt("Four"));
    assert!(start["params"].get("additionalContext").is_none());
    complete(&mut host, &start, "four");
    let start = frame(&host.begin_followup("Queued again"));
    assert!(start["params"].get("additionalContext").is_none());
    complete(&mut host, &start, "queued-again");

    host.exit(0, "");
    let batch = host.begin_followup("Five");
    let start = connect(&mut host, batch, RETAINS);
    assert_eq!(text(&start), "Five");
    assert_eq!(start["params"]["additionalContext"], context);
}

#[test]
fn text_is_never_lost_or_turned_into_a_command() {
    for (prompt, lines) in [
        ("Other rules\n\nQuestion", owned(&["Rules"])),
        ("Rules", owned(&["Rules"])),
        ("Rules\n\n  ", owned(&["Rules"])),
        ("Rules\nQuestion", owned(&["Rules"])),
        ("Rules\n\n/compact", owned(&["Rules"])),
        ("\n\nQuestion", owned(&[""])),
    ] {
        let mut host = codex(json!({}));
        let batch = host.begin_codex(prompt, &lines);
        let start = connect(&mut host, batch, RETAINS);
        assert_eq!(text(&start), prompt);
        assert!(start["params"].get("additionalContext").is_none());
    }

    // A second turn is refused without replacing the active turn's lines.
    let lines = owned(&["Rules"]);
    let mut host = codex(json!({}));
    let opening = host.begin_codex("Rules\n\nQuestion", &lines);
    let refused = host.begin_codex("Late", &[]);
    assert_eq!(events(&refused)[0]["kind"], "error");
    let start = connect(&mut host, opening, RETAINS);
    assert_eq!(text(&start), "Question");
    assert_eq!(values(&start)[0].1, "Rules");
}

#[test]
fn plain_turns_keep_the_recorded_frames_on_every_release() {
    let settings = json!({"model":"synthetic","cwd":"work","reasoning_effort":"high"});
    let exchange = |reply: Value| {
        let mut host = codex(settings.clone());
        let opening = host.begin("hello");
        let ready = host.receive(json!({"id":1,"result":reply}));
        let start = host.receive(json!({"id":2,"result":{"thread":{"id":THREAD}}}));
        (opening, ready, start)
    };
    let recorded = exchange(json!({}));
    assert_eq!(exchange(json!({"userAgent":RETAINS})), recorded);
    assert_eq!(
        exchange(json!({"userAgent":"tico-keeper/0.140.0"})),
        recorded
    );
}

#[test]
fn a_capacity_retry_repeats_instructions_without_repeating_input() {
    let mut host = codex(json!({}));
    let batch = host.begin_codex("Rules\n\nQuestion", &owned(&["Rules"]));
    let start = connect(&mut host, batch, RETAINS);
    answer(&mut host, &start, json!({"turn":{"id":"one"}}));
    let batch = host.receive(
        json!({"method":"turn/completed","params":{"threadId":THREAD,
        "turn":{"id":"one","status":"failed",
            "error":{"message":"Selected model is at capacity. Please try a different model."}}}}),
    );
    let failed = events(&batch)
        .into_iter()
        .find(|row| row["kind"] == "turn_failed")
        .unwrap();
    let retry = frame(&host.retry_capacity(&failed));
    assert_eq!(retry["method"], "turn/start");
    assert_eq!(retry["params"]["input"], json!([]));
    assert_eq!(
        retry["params"]["additionalContext"],
        start["params"]["additionalContext"]
    );
}

#[test]
fn managed_skills_and_instructions_are_negotiated_separately() {
    let root = "fixture-state/skill-sessions/one/.claude/skills";
    let lines = owned(&["Rules"]);
    for (agent, retained) in [(RETAINS, true), ("tico-keeper/0.140.0", false)] {
        for accepted in [true, false] {
            let mut host = codex(json!({"skill_roots":[root]}));
            let request = frame(&host.begin_codex("Rules\n\nQuestion", &lines));
            let request = frame(&answer(&mut host, &request, json!({"userAgent":agent})));
            assert_eq!(request["method"], "skills/extraRoots/set");
            assert_eq!(request["params"], json!({"extraRoots":[root]}));
            let batch = if accepted {
                answer(&mut host, &request, json!({}))
            } else {
                host.receive(json!({"id":request["id"],
                    "error":{"code":-32601,"message":"method not found"}}))
            };
            let request = frame(&batch);
            assert_eq!(request["method"], "thread/start");
            assert!(!request.to_string().contains(root));
            let start = frame(&answer(
                &mut host,
                &request,
                json!({"thread":{"id":THREAD}}),
            ));
            assert!(!start.to_string().contains(root));
            assert_eq!(start["params"].get("additionalContext").is_some(), retained);
            assert_eq!(
                text(&start),
                if retained {
                    "Question"
                } else {
                    "Rules\n\nQuestion"
                }
            );
        }
    }
}

#[test]
fn a_broken_release_is_refused_before_a_session_opens() {
    for (rules, agent, reason) in [
        (json!(["0.170.0"]), "tico-keeper/0.170.0 (Linux)", "0.170.0"),
        (
            json!(["0.168.0", ">=0.170.0  <0.172.0"]),
            "tico-keeper/0.171.3",
            ">=0.170.0 <0.172.0",
        ),
        // A quota code inside a version is not a quota refusal.
        (json!(["0.429.0"]), "tico-keeper/0.429.0", "0.429.0"),
    ] {
        let mut host = codex(json!({"broken_versions":rules,"skill_roots":["skills"]}));
        let request = frame(&host.begin_codex("Rules\n\nQuestion", &owned(&["Rules"])));
        let batch = answer(&mut host, &request, json!({"userAgent":agent}));
        let [Effect::Event(row), Effect::Close, Effect::Terminate] = &batch[..] else {
            panic!("expected only a refusal, got {batch:?}")
        };
        let version = agent["tico-keeper/".len()..].split(' ').next().unwrap();
        let text = format!("Codex {version} is a known-broken release ({reason})");
        assert_eq!(row["kind"], "turn_failed");
        assert!(row["error"].as_str().unwrap().starts_with(&text), "{row}");
        assert_eq!(row["limit"], false);
        assert!(row.get("auth_rejected").is_none());
        assert!(!host.active() && host.thread_id().is_none());
        assert_eq!(host.codex_refusal(), row["error"].as_str());

        // Nothing the process still says can start a turn.
        let late = json!({"method":"turn/started","params":{"threadId":THREAD,
            "turn":{"id":"late"}}});
        assert!(host.receive(late).is_empty());
        assert!(!host.active());

        // The next process can be a repaired installation.
        host.exit(0, "");
        let request = frame(&host.begin_codex("Again", &[]));
        assert_eq!(request["method"], "initialize");
        assert!(host.codex_refusal().is_none());
        let batch = answer(&mut host, &request, json!({"userAgent":RETAINS}));
        assert_eq!(frame(&batch)["method"], "skills/extraRoots/set");
    }
}

#[test]
fn only_a_listed_release_or_an_invalid_list_is_refused() {
    for (rules, agent) in [
        (json!(["0.170.0"]), "tico-keeper/0.171.0"),
        (json!([]), "tico-keeper/0.170.0"),
        (Value::Null, "tico-keeper/0.170.0"),
        // No version means there is no evidence of a broken release.
        (json!(["<9.0.0"]), "tico-keeper/next"),
        (json!(["<9.0.0"]), ""),
    ] {
        let mut host = codex(json!({"broken_versions":rules}));
        let batch = host.begin("Question");
        connect(&mut host, batch, agent);
        assert!(host.codex_refusal().is_none(), "{agent}");
    }
    for rules in [json!(["latest"]), json!([""]), json!("0.170.0")] {
        let mut host = codex(json!({"broken_versions":rules}));
        let request = frame(&host.begin("Question"));
        let batch = answer(&mut host, &request, json!({"userAgent":RETAINS}));
        assert_eq!(events(&batch)[0]["kind"], "turn_failed");
        assert!(host.codex_refusal().unwrap().contains("invalid"));
    }
}
