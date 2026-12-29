//! What a prompt repeats, holds or withholds when a session resumes, runs a
//! command or is replaced. Synthetic plans only. No provider runs here.
use anyhow::Result;
use runner_rust::{
    continuity::{Plan, settle},
    state::Store,
};
use serde_json::{Value, json};

const RULES: &str = "Sample repository rule";
const PIPELINE: &str = "Pipeline list alpha";
const STAGE: &str = "Stage list one";
const STANDING: &str = "an AI teammate at";
const UNCHANGED: &str = "Standing instructions and data are unchanged";

/// How a turn ends. A completed turn reports its context size and whether the
/// provider compacted during it.
#[derive(Clone, Copy)]
enum End {
    Done,
    Compacted,
    Failed(&'static str),
}

struct Sent {
    text: String,
    restore: String,
    notes: Option<Value>,
}

struct Lab {
    _root: tempfile::TempDir,
    store: Store,
}

impl Lab {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        Ok(Self {
            store: Store(root.path().to_owned()),
            _root: root,
        })
    }

    fn open(&self, a: &Value) -> Result<Plan> {
        Plan::open(&self.store, a, &mut a["config"].clone(), false)
    }

    fn run(&self, a: &Value, end: End) -> Result<Sent> {
        let mut plan = self.open(a)?;
        let sent = Sent {
            text: plan.prompt(a),
            restore: plan.restore(),
            notes: plan.notes(),
        };
        let (outcome, error) = match end {
            End::Done | End::Compacted => {
                plan.context(200, matches!(end, End::Compacted));
                ("completed", Value::Null)
            }
            End::Failed(error) => ("failed", json!(error)),
        };
        plan.stage(Some("confirmed"), outcome, &error)?;
        settle(&self.store, a["id"].as_str().unwrap(), true)?;
        Ok(sent)
    }
}

fn turn(id: &str) -> Value {
    json!({
        "id":id,"bot":"guide","conversation":{"id":"room","kind":"task"},
        "config":{"runtime":"claude","model":"synthetic","session":"task"},
        "message":{"id":id,"body":format!("Question {id}"),"from_actor":"human:sample"},
        "task":{"id":"card","title":"Sample task","checkpoint":"Half done"},
        "pipeline_notes":{"pipeline":PIPELINE,"stage":STAGE},
        "_repo_rules":RULES,
        "run_header":format!("Card for {id}")
    })
}

fn typed(id: &str, body: &str, refs: Value) -> Value {
    let mut a = turn(id);
    a["message"]["body"] = json!(body);
    a["message"]["refs"] = refs;
    a
}

fn both(status: &str) -> Option<Value> {
    Some(json!({"pipeline":status,"stage":status}))
}

#[test]
fn each_short_prompt_opens_with_its_own_run_until_context_may_be_gone() -> Result<()> {
    let lab = Lab::new()?;
    for (id, end, compact_first, short) in [
        ("new", End::Done, false, false),
        ("held", End::Done, false, true),
        ("compacts", End::Compacted, false, true),
        ("after", End::Done, false, false),
        ("again", End::Done, false, true),
        ("first", End::Done, true, false),
        ("last", End::Done, false, true),
    ] {
        let mut a = turn(id);
        a["config"]["compact_first"] = json!(compact_first);
        let sent = lab.run(&a, end)?;
        let mut parts = sent.text.split("\n\n");
        let opening = parts.next().unwrap();
        assert_eq!(opening.starts_with(UNCHANGED), short, "{id}");
        assert_eq!(sent.text.contains(STANDING), !short, "{id}");
        assert_eq!(sent.restore.contains(STANDING), short, "{id}");
        if short {
            let run = parts.next().unwrap();
            assert!(run.starts_with(&format!("Run {id} in conversation room")));
            assert!(run.contains(&format!("Tico-Run: {id}")));
        }
        assert!(sent.text.contains(&format!("Question {id}")));
        assert!(sent.text.ends_with(&format!("\n\nCard for {id}")));
    }
    Ok(())
}

#[test]
fn a_session_without_room_repeats_everything_except_the_rules_it_holds() -> Result<()> {
    for runtime in ["claude", "pi"] {
        let lab = Lab::new()?;
        for (id, end, given) in [
            ("one", End::Done, true),
            ("two", End::Compacted, false),
            ("three", End::Done, true),
            ("four", End::Done, false),
        ] {
            let mut a = turn(id);
            a["config"]["runtime"] = json!(runtime);
            a["config"]["compact_at"] = json!(1_000);
            let sent = lab.run(&a, end)?;
            assert!(sent.text.contains(STANDING), "{runtime} {id}");
            assert_eq!(sent.notes, both("given"), "{runtime} {id}");
            assert_eq!(sent.text.contains(RULES), given, "{runtime} {id}");
            // A compaction gives back the rules alone.
            assert_eq!(sent.restore.contains(RULES), !given, "{runtime} {id}");
            for kept in [STANDING, PIPELINE, STAGE, "Sample task"] {
                assert!(!sent.restore.contains(kept), "{runtime} {id} {kept}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_stateless_task_repeats_everything_except_the_rules_it_holds() -> Result<()> {
    let lab = Lab::new()?;
    for (id, given) in [("one", true), ("two", false)] {
        let mut a = turn(id);
        a["config"]["stateless"] = json!(true);
        let sent = lab.run(&a, End::Done)?;
        assert!(sent.text.contains(STANDING) && sent.notes == both("given"));
        assert_eq!(sent.text.contains(RULES), given, "{id}");
    }
    Ok(())
}

#[test]
fn a_failed_turn_never_counts_as_giving_the_rules() -> Result<()> {
    let lab = Lab::new()?;
    let failed = End::Failed("Synthetic failure");
    for (id, end, given) in [
        ("zero", End::Done, true),
        ("one", failed, false),
        ("two", End::Done, true),
        ("three", End::Done, false),
        ("four", failed, false),
        ("five", End::Done, true),
    ] {
        let sent = lab.run(&turn(id), end)?;
        assert_eq!(sent.text.contains(RULES), given, "{id}");
    }
    Ok(())
}

#[test]
fn a_command_sends_only_its_text_and_gives_nothing_to_the_session() -> Result<()> {
    let lab = Lab::new()?;
    lab.run(&turn("first"), End::Done)?;
    lab.run(&turn("fails"), End::Failed("Synthetic failure"))?;
    for (id, body, refs) in [
        ("command", "/context  ", json!({"command":"context"})),
        ("control", "Pause it", json!({"goal_action":"pause"})),
    ] {
        let sent = lab.run(&typed(id, body, refs), End::Done)?;
        assert_eq!(sent.text, body);
        assert!(sent.restore.is_empty() && sent.notes.is_none());
    }
    let next = lab.run(&turn("next"), End::Done)?;
    assert!(next.text.contains(RULES) && next.text.contains(STANDING));
    assert_eq!(next.notes, both("given"));
    Ok(())
}

#[test]
fn a_command_keeps_only_unchanged_rules_that_were_already_held() -> Result<()> {
    let refs = json!({"command":"context"});
    for (case, end, edited, given) in [
        ("same", End::Done, false, false),
        ("edited", End::Done, true, true),
        ("compacted", End::Compacted, false, true),
        ("failed", End::Failed("Synthetic failure"), false, true),
    ] {
        let lab = Lab::new()?;
        lab.run(&turn("first"), End::Done)?;
        let mut command = typed("command", "/context", refs.clone());
        let mut next = turn("next");
        if edited {
            command["_repo_rules"] = json!("Edited rule");
            next["_repo_rules"] = json!("Edited rule");
        }
        assert_eq!(lab.run(&command, end)?.text, "/context", "{case}");
        let rules = next["_repo_rules"].as_str().unwrap().to_owned();
        let sent = lab.run(&next, End::Done)?;
        assert_eq!(sent.text.contains(&rules), given, "{case}");
        // Everything else is sent again after a command.
        assert!(sent.text.contains(STANDING), "{case}");
        assert_eq!(sent.notes, both("given"), "{case}");
    }
    Ok(())
}

#[test]
fn receipts_follow_the_text_each_session_received() -> Result<()> {
    let lab = Lab::new()?;
    assert_eq!(lab.run(&turn("first"), End::Done)?.notes, both("given"));

    let second = turn("second");
    let mut plan = lab.open(&second)?;
    let text = plan.prompt(&second);
    assert!(!text.contains(PIPELINE) && !text.contains(STAGE));
    assert_eq!(plan.notes(), both("held"));
    let restore = plan.restore();
    assert!(restore.contains(PIPELINE) && restore.contains(STAGE));
    // The provider accepted the omitted text after compacting.
    plan.refreshed();
    assert_eq!(plan.notes(), both("given"));

    let mut bare = turn("bare");
    bare.as_object_mut().unwrap().remove("pipeline_notes");
    assert_eq!(Lab::new()?.run(&bare, End::Done)?.notes, None);
    Ok(())
}

#[test]
fn a_replacement_gets_the_whole_prompt_with_notes_ahead_of_the_card() -> Result<()> {
    let lab = Lab::new()?;
    lab.run(&turn("old"), End::Done)?;
    let held = lab.run(&turn("refused"), End::Failed("invalid_encrypted_content"))?;
    assert!(!held.text.contains(RULES) && !held.text.contains(PIPELINE));

    let mut a = turn("fresh");
    a["history"] = json!([
        {"id":"old","from_actor":"human:sample","body":"Seen before"},
        {"id":"reply","from_actor":"bot:guide","body":"Own earlier reply","refs":{"by_run":"old"}},
        {"id":"fresh","from_actor":"human:sample","body":"Question fresh"}
    ]);
    let sent = lab.run(&a, End::Done)?;
    assert!(sent.restore.is_empty() && !sent.text.contains(UNCHANGED));
    assert!(!sent.text.contains("Seen before"));
    assert_eq!(sent.notes, both("given"));
    let mut rest = sent.text.as_str();
    for part in [
        STANDING,
        "Run fresh in conversation room",
        "Sample task",
        "Half done",
        RULES,
        "Own earlier reply",
        PIPELINE,
        STAGE,
        "Question fresh",
        "New session.",
    ] {
        let (_, after) = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("{part} is missing or out of order"));
        rest = after;
    }
    assert!(rest.ends_with("\n\nCard for fresh"));

    // Once accepted, the new session holds what its predecessor held.
    let next = lab.run(&turn("next"), End::Done)?;
    assert!(next.text.starts_with(UNCHANGED) && !next.text.contains(RULES));
    assert_eq!(next.notes, both("held"));
    Ok(())
}

#[test]
fn a_fallback_session_holds_its_own_notes_and_leaves_the_primarys_rules() -> Result<()> {
    let lab = Lab::new()?;
    lab.run(&turn("primary"), End::Done)?;
    for (id, stage, notes) in [
        ("hop", STAGE, both("given")),
        ("same", STAGE, both("held")),
        (
            "moved",
            "Stage list two",
            Some(json!({"pipeline":"held","stage":"given"})),
        ),
    ] {
        let mut a = turn(id);
        a["config"]["task_model_fallback"] = json!(true);
        a["pipeline_notes"]["stage"] = json!(stage);
        let sent = lab.run(&a, End::Done)?;
        assert_eq!(sent.notes, notes, "{id}");
        assert_eq!(sent.text.contains(PIPELINE), id == "hop", "{id}");
        assert_eq!(sent.text.contains(stage), id != "same", "{id}");
        // Nothing records that the fallback holds these.
        assert!(sent.text.contains(STANDING) && sent.text.contains(RULES));
    }
    let back = lab.run(&turn("back"), End::Done)?;
    assert!(back.text.contains(STANDING) && back.text.contains("Half done"));
    assert!(!back.text.contains(RULES) && back.restore.contains(RULES));
    assert_eq!(back.notes, both("given"));
    Ok(())
}
