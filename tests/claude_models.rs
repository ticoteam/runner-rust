//! Claude model discovery from synthetic probes. Nothing here starts a CLI.
use runner_rust::providers::claude_models::{
    Accepts, Discovery, Probe, Reply, available, own_version,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const HOUR: Duration = Duration::from_secs(3600);

// Written out separately from the implementation, newest release first.
const BOUNDARIES: [(u64, &[&str]); 10] = [
    (354, &["claude-opus-5-6", "claude-sonnet-5-6"]),
    (321, &["claude-fable-5-2"]),
    (293, &["claude-haiku-5-5"]),
    (284, &["claude-sonnet-5-5"]),
    (280, &["claude-opus-5-5"]),
    (257, &["claude-fable-5-1"]),
    (219, &["claude-opus-5"]),
    (169, &["claude-fable-5"]),
    (154, &["claude-opus-4-8"]),
    (111, &["claude-opus-4-7"]),
];
const UNGATED: [&str; 5] = [
    "claude-opus-4-6",
    "claude-opus-4-5",
    "claude-sonnet-5",
    "claude-sonnet-4-6",
    "claude-haiku-4-5",
];

fn at(patch: u64) -> Vec<&'static str> {
    available(&format!("2.1.{patch} (Claude Code)"))
}

fn sorted(mut names: Vec<&'static str>) -> Vec<&'static str> {
    names.sort_unstable();
    names
}

fn probe(changes: Value) -> Probe {
    let mut fields = json!({
        "synthetic":true, "executable":"fixture-claude", "sign_in":"ready",
        "version":{"success":true,"stdout":"2.1.353 (Claude Code)\n"}
    });
    for (name, value) in changes.as_object().unwrap() {
        fields[name] = value.clone();
    }
    serde_json::from_value(fields).unwrap()
}

fn reply(models: Value) -> Reply {
    Reply {
        lines: vec![
            json!({"type":"control_response","response":{"subtype":"success",
                "request_id":"tico-models","response":{"models":models}}})
            .to_string(),
        ],
        exit: Some(0),
    }
}

fn one(slug: &str) -> Reply {
    reply(json!([{"value":slug,"resolvedModel":slug}]))
}

fn slug(row: &Value) -> &Value {
    &row["listed_models"][0]["slug"]
}

#[test]
fn each_named_model_appears_at_its_first_release() {
    for (patch, names) in BOUNDARIES {
        let expected: Vec<_> = BOUNDARIES
            .iter()
            .filter(|(first, _)| *first <= patch)
            .flat_map(|(_, names)| names.iter().copied())
            .chain(UNGATED)
            .collect();
        assert_eq!(sorted(at(patch)), sorted(expected.clone()), "at {patch}");
        let before = expected
            .into_iter()
            .filter(|name| !names.contains(name))
            .collect();
        assert_eq!(sorted(at(patch - 1)), sorted(before), "before {patch}");
    }
    assert_eq!(at(354).len(), 16);
    // Compare numbers, not text, and let a newer minor or major pass.
    assert_eq!(sorted(at(99)), sorted(UNGATED.to_vec()));
    assert_eq!(sorted(at(1000)), sorted(at(354)));
    assert_eq!(available("2.2.0 (Claude Code)"), at(354));
    assert_eq!(available("3.0.0 (Claude Code)"), at(354));
    assert_eq!(available("2.0.999 (Claude Code)"), at(110));
}

#[test]
fn unknown_and_wrapper_versions_hide_no_model() {
    for output in [
        "",
        "0.4.1",
        "2.1.100",
        "npx 10.9.2",
        "v2.1.100 (Claude Code)",
    ] {
        assert_eq!(available(output), at(354), "{output:?}");
    }
}

#[test]
fn only_the_cli_line_supplies_a_release() {
    for (output, expected) in [
        ("2.1.326 (Claude Code)", [2, 1, 326]),
        ("  2.1.38 (claude code)\n", [2, 1, 38]),
        ("2.1.40-beta.1 (Claude Code)", [2, 1, 40]),
        ("2.1.41-rc1+demo (Claude Code)", [2, 1, 41]),
        ("wrapper 2.30.0\n2.1.300 (Claude Code)", [2, 1, 300]),
    ] {
        assert_eq!(own_version(output), Some(expected), "{output:?}");
    }
    for output in [
        "2.1.326",
        "npx 10.9.2",
        "v2.1.326 (Claude Code)",
        "codex-cli 0.169.0",
        "2.1.99999999999999999999 (Claude Code)",
        "",
    ] {
        assert_eq!(own_version(output), None, "{output:?}");
    }
}

#[test]
fn version_output_is_one_bounded_line_and_a_failed_probe_is_unknown() {
    let row = |version: Value| {
        Discovery::default()
            .observe(
                "",
                &probe(json!({"version":version})),
                Instant::now(),
                || None,
            )
            .unwrap()
    };
    let old = "2.1.110 (Claude Code)";
    let stderr = row(json!({"success":true,"stdout":" \n","stderr":format!("{old}\nmore")}));
    assert_eq!(stderr["version"], old);
    assert_eq!(stderr["models"], json!(at(110)));
    // Readiness reads the first line only, so a wrapper's banner is unknown.
    let wrapped = row(json!({"success":true,"stdout":format!("wrapper 1.0.0\n{old}")}));
    assert_eq!(wrapped["version"], "wrapper 1.0.0");
    assert_eq!(wrapped["models"], json!(at(354)));
    let long = row(json!({"success":true,"stdout":"é".repeat(101)}));
    assert_eq!(long["version"], "é".repeat(100));
    let failed = row(json!({"success":false,"stdout":old}));
    assert_eq!(failed["version"], "");
    assert_eq!(failed["models"], json!(at(354)));

    let absent = Discovery::default()
        .observe(
            "",
            &probe(json!({"executable":null})),
            Instant::now(),
            || panic!("nothing is installed"),
        )
        .unwrap();
    assert_eq!(absent["version"], "");
    assert!(absent.get("listed_models").is_none());
}

#[test]
fn initialize_rows_use_real_ids_supported_efforts_and_first_names() {
    let rows = reply(json!([
        {"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)",
         "supportedEffortLevels":["low","high"]},
        {"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Synthetic Opus",
         "supportedEffortLevels":["high","max","ultra"]},
        {"value":"old","resolvedModel":"claude-haiku-4-5-20251001","displayName":"Synthetic Haiku","overflow":true},
        {"value":"new","resolvedModel":"claude-demo-20260101","displayName":"Demo"},
        {"value":"cloud","resolvedModel":"us.vendor.claude-opus-5-5-v1:0"},
        {"value":"sonnet","displayName":"No id"}
    ]))
    .models()
    .unwrap();
    assert_eq!(
        json!(rows),
        json!([
            {"slug":"claude-opus-5-5","efforts":["low","high","max"],"default_effort":null,
             "display_name":"Synthetic Opus"},
            {"slug":"claude-haiku-4-5","efforts":[],"default_effort":null,
             "display_name":"Synthetic Haiku","legacy":true},
            {"slug":"claude-demo-20260101","efforts":[],"default_effort":null,"display_name":"Demo"}
        ])
    );
}

#[test]
fn a_current_alias_clears_the_legacy_mark() {
    let rows = reply(json!([
        {"value":"claude-opus-5","resolvedModel":"claude-opus-5","displayName":"First","overflow":true},
        {"value":"opus","resolvedModel":"claude-opus-5","displayName":"Second"}
    ]))
    .models()
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].get("legacy").is_none());
    assert_eq!(rows[0]["display_name"], "First");
}

#[test]
fn empty_and_oversized_lists_are_no_answer() {
    let many = |count: usize| {
        let rows: Vec<_> = (0..count)
            .map(|n| json!({"resolvedModel":format!("claude-{n}")}))
            .collect();
        reply(json!(rows)).models()
    };
    assert_eq!(many(0), None);
    assert_eq!(many(100).unwrap().len(), 100);
    assert_eq!(many(101), None);
    assert_eq!(reply(Value::Null).models(), None);
}

#[test]
fn only_the_first_matching_reply_with_a_clean_exit_counts() {
    let mut answer = one("claude-first");
    let mut other: Value = serde_json::from_str(&one("claude-other").lines[0]).unwrap();
    other["response"]["request_id"] = json!("another-request");
    answer.lines.insert(0, other.to_string());
    answer.lines.insert(0, "not json".into());
    answer
        .lines
        .insert(0, json!({"type":"system","subtype":"hook"}).to_string());
    answer.lines.extend(one("claude-late").lines);
    let rows = answer.models().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["slug"], "claude-first");
    for exit in [Some(1), Some(-9), None] {
        answer.exit = exit;
        assert_eq!(answer.models(), None, "{exit:?}");
    }
}

#[test]
fn a_login_is_asked_hourly_and_a_failure_keeps_its_last_list() {
    let mut discovery = Discovery::default();
    let probe = probe(json!({}));
    let start = Instant::now();
    let row = discovery
        .observe("", &probe, start, || Some(one("claude-one")))
        .unwrap();
    assert_eq!(slug(&row), "claude-one");
    let row = discovery
        .observe("", &probe, start + HOUR - Duration::from_nanos(1), || {
            panic!("asked within the hour")
        })
        .unwrap();
    assert_eq!(slug(&row), "claude-one");

    let mut failed = one("claude-failed");
    failed.exit = Some(1);
    let row = discovery
        .observe("", &probe, start + HOUR, || Some(failed))
        .unwrap();
    assert_eq!(slug(&row), "claude-one");
    let row = discovery
        .observe(
            "",
            &probe,
            start + HOUR * 2 - Duration::from_nanos(1),
            || panic!("a failure also waits an hour"),
        )
        .unwrap();
    assert_eq!(slug(&row), "claude-one");
    let row = discovery
        .observe("", &probe, start + HOUR * 2, || Some(one("claude-two")))
        .unwrap();
    assert_eq!(slug(&row), "claude-two");
}

#[test]
fn executables_logins_and_versions_have_separate_lists() {
    let mut discovery = Discovery::default();
    let now = Instant::now();
    let base = probe(json!({}));
    let upgraded = probe(json!({"version":{"success":true,"stdout":"2.1.354 (Claude Code)"}}));
    let moved = probe(json!({"executable":"other-claude"}));
    for (login, probe, name) in [
        ("", &base, "claude-own"),
        ("team", &base, "claude-team"),
        ("", &upgraded, "claude-upgraded"),
        ("", &moved, "claude-moved"),
    ] {
        let row = discovery
            .observe(login, probe, now, || Some(one(name)))
            .unwrap();
        assert_eq!(slug(&row), name);
    }
    let row = discovery
        .observe("", &base, now, || panic!("already listed"))
        .unwrap();
    assert_eq!(slug(&row), "claude-own");
    // A failed first ask on a new version never borrows the old list.
    let next = probe(json!({"version":{"success":true,"stdout":"2.1.355 (Claude Code)"}}));
    let row = discovery.observe("", &next, now, || None).unwrap();
    assert!(row.get("listed_models").is_none());
    assert_eq!(row["models"], json!(at(355)));
}

#[test]
fn sign_out_forgets_the_list_and_other_states_withhold_it() {
    let mut discovery = Discovery::default();
    let now = Instant::now();
    let ready = probe(json!({}));
    for login in ["", "team"] {
        discovery
            .observe(login, &ready, now, || Some(one("claude-old")))
            .unwrap();
    }
    for changes in [
        json!({"sign_in":"rejected"}),
        json!({"sign_in":"failed"}),
        json!({"sign_in":"unknown"}),
        json!({"turn_key":true}),
    ] {
        let row = discovery
            .observe("", &probe(changes), now, || panic!("must not ask"))
            .unwrap();
        assert!(row.get("listed_models").is_none());
        assert_eq!(row["models"], json!(at(353)));
    }
    let row = discovery
        .observe("", &ready, now, || panic!("still kept"))
        .unwrap();
    assert_eq!(slug(&row), "claude-old");

    let row = discovery
        .observe("", &probe(json!({"sign_in":"missing"})), now, || {
            panic!("signed out")
        })
        .unwrap();
    assert!(row.get("listed_models").is_none());
    let row = discovery
        .observe("", &ready, now, || Some(one("claude-new")))
        .unwrap();
    assert_eq!(slug(&row), "claude-new");
    let row = discovery
        .observe("team", &ready, now, || panic!("another login is kept"))
        .unwrap();
    assert_eq!(slug(&row), "claude-old");
}

#[test]
fn a_managed_computer_is_not_asked() {
    let mut discovery = Discovery::default();
    let now = Instant::now();
    let managed = probe(json!({"managed":true}));
    let row = discovery
        .observe("", &managed, now, || {
            panic!("managed settings may run hooks")
        })
        .unwrap();
    assert!(row.get("listed_models").is_none());
    assert_eq!(row["models"], json!(at(353)));
    // The skipped ask holds the hour, then an unmanaged computer is asked.
    let row = discovery
        .observe("", &probe(json!({})), now + HOUR, || {
            Some(one("claude-now"))
        })
        .unwrap();
    assert_eq!(slug(&row), "claude-now");
}

#[test]
fn hubs_receive_only_the_list_fields_they_accept() {
    let plain = json!([{"slug":"claude-current"}]);
    let marked = json!([{"slug":"claude-current"},{"slug":"claude-older","legacy":true}]);
    let runtimes = json!({
        "claude":{"models":["claude-opus-5"],"listed_models":marked},
        "antigravity":{"listed_models":plain}, "codex":{}
    });
    let sent = |accepts: Accepts| {
        let mut body = runtimes.clone();
        accepts.filter(&mut body);
        assert_eq!(body["claude"]["models"], json!(["claude-opus-5"]));
        ["claude", "antigravity"].map(|name| body[name].get("listed_models").is_some())
    };
    let mut accepts = Accepts::default();
    assert_eq!(sent(accepts), [false, false]);
    accepts.update(Some(&json!({"readiness_listed_legacy":true})));
    assert_eq!(sent(accepts), [false, false]);
    accepts.update(Some(&json!({"readiness_listed_models":true})));
    assert_eq!(sent(accepts), [false, true]);
    accepts.update(Some(
        &json!({"readiness_listed_models":true,"readiness_listed_legacy":true}),
    ));
    assert_eq!(sent(accepts), [true, true]);
    accepts.update(None);
    assert_eq!(sent(accepts), [true, true]);
    accepts.update(Some(&json!({})));
    assert_eq!(sent(accepts), [false, false]);
}

#[test]
fn a_probe_must_be_marked_synthetic() {
    let result = Discovery::default().observe(
        "",
        &probe(json!({"synthetic":false})),
        Instant::now(),
        || panic!("must not ask"),
    );
    assert!(result.is_err());
}
