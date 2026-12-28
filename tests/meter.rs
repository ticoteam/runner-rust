use runner_rust::{
    meter::{Features, Meter, billing_for},
    providers::{Adapter, Effect},
};
use serde_json::{Value, json};

const ALL: Features = Features {
    usage_requests: true,
    usage_request_main: true,
    usage_cache_writes: true,
    usage_cache_write_1h: true,
};

#[test]
fn repeated_codex_progress_counts_only_new_usage() {
    let settings = json!({"runtime":"codex","model":"fixture","source":"login"});
    let mut meter = Meter::default();
    meter.begin(&settings);
    let mut adapter = Adapter::new("codex", settings).unwrap();
    adapter.begin("example");
    adapter.receive(json!({"method":"turn/started","params":{
        "threadId":"synthetic", "turn":{"id":"one"}
    }}));
    let frame = json!({"method":"thread/tokenUsage/updated","params":{
        "threadId":"synthetic","turnId":"one","tokenUsage":{
            "last":{"inputTokens":15,"cachedInputTokens":6,"outputTokens":2},
            "total":{"inputTokens":615,"cachedInputTokens":406,"outputTokens":82}
        }
    }});
    for message in [frame.clone(), frame] {
        for effect in adapter.receive(message) {
            if let Effect::Event(payload) = effect
                && payload["kind"] == "tokens"
            {
                meter.record(&payload);
            }
        }
    }
    let part = json!({
        "input_tokens":9,"cached_tokens":6,"cache_write_tokens":0,"output_tokens":2,
        "runtime":"codex","harness":"codex","effort":"","model":"fixture",
        "billing":"subscription","profile_used":null
    });
    let mut expected = part.clone();
    expected["segments"] = json!([part]);
    assert_eq!(meter.finish(ALL), Some(expected));
}

#[test]
fn server_selects_compatible_fields_independently() {
    for flags in 0..16 {
        let supported = Features {
            usage_requests: flags & 1 != 0,
            usage_request_main: flags & 2 != 0,
            usage_cache_writes: flags & 4 != 0,
            usage_cache_write_1h: flags & 8 != 0,
        };
        let mut meter = Meter::default();
        meter.begin(&json!({"runtime":"claude","model":"default"}));
        meter.record(&json!({"model":"observed","usage":{
            "input":53, "cached":11, "cache_write":20, "cache_write_1h":"8",
            "output":5, "requests":[[16,5,3,1],[24,6,1,0],[2,0,1]]
        }}));
        let usage = meter.finish(supported).unwrap();
        let part = &usage["segments"][0];
        assert_eq!(part["model"], "observed");
        assert_eq!(part["cached_tokens"], 11);
        assert_eq!(part["output_tokens"], 5);
        assert_eq!(part["input_tokens"], if flags & 4 == 0 { 42 } else { 22 });
        assert_eq!(part.get("cache_write_tokens").is_some(), flags & 4 != 0);
        assert_eq!(
            part.get("cache_write_1h_tokens").is_some(),
            flags & 12 == 12
        );
        assert!(usage.get("requests").is_none());
        match flags & 3 {
            1 => assert_eq!(part["requests"], json!([[16, 5, 3], [24, 6, 1], [2, 0, 1]])),
            3 => assert_eq!(
                part["requests"],
                json!([[16, 5, 3, 1], [24, 6, 1, 0], [2, 0, 1]])
            ),
            _ => assert!(part.get("requests").is_none()),
        }
    }
}

#[test]
fn fallback_retains_each_used_provider_and_summarizes_the_last() {
    let mut meter = Meter::default();
    meter.begin(&json!({"runtime":"antigravity"}));
    meter.record(&json!({"input":98,"output":7}));
    meter.record(&json!({"usage":{"cached":42,"requests":[]}}));
    meter.begin(&json!({"runtime":"pi","profile":"lab","model":"fixed"}));
    meter.record(&json!({"model":"ignored","usage":{
        "input":30,"cached":10,"cache_write":7,"output":6,"requests":[[20,10,6]]
    }}));
    assert!(!meter.full());
    meter.begin(
        &json!({"runtime":"claude","source":"subscription","subscription":"fixture",
        "harness":"claude-code","reasoning_effort":"high","profile":"","model":" default "}),
    );
    meter.record(&json!({"model":"early","usage":{
        "input":10,"cached":3,"cache_write":4,"cache_write_1h":2,"requests":[]
    }}));
    meter.record(&json!({"model":"latest","usage":{"input":9,"output":4}}));
    assert!(meter.full());
    let usage = meter.finish(ALL).unwrap();
    assert_eq!(
        usage,
        json!({
            "runtime":"claude","harness":"claude-code","model":"latest","effort":"high",
            "profile_used":null,"billing":"subscription","input_tokens":25,"cached_tokens":13,
            "cache_write_tokens":4,"cache_write_1h_tokens":2,"output_tokens":10,
            "segments":[
                {"runtime":"pi","harness":"pi","model":"fixed","effort":"","profile_used":"lab",
                 "billing":"api","input_tokens":13,"cached_tokens":10,"cache_write_tokens":7,
                 "output_tokens":6,"requests":[[20,10,6]]},
                {"runtime":"claude","harness":"claude-code","model":"latest","effort":"high",
                 "profile_used":null,"billing":"subscription","input_tokens":12,"cached_tokens":3,
                 "cache_write_tokens":4,"cache_write_1h_tokens":2,"output_tokens":4,"requests":[]}
            ]
        })
    );
}

#[test]
fn hourly_split_requires_every_positive_write_to_report_it() {
    for unknown in [true, false] {
        let mut meter = Meter::default();
        meter.begin(&json!({"runtime":"claude"}));
        meter.record(&json!({"usage":{"input":8,"cache_write":5,"cache_write_1h":2}}));
        meter.record(&json!({"usage":{"input":6,"cache_write":u8::from(unknown)}}));
        meter.record(&json!({"usage":{"input":10,"cache_write":"4","cache_write_1h":"3"}}));
        let usage = meter.finish(ALL).unwrap();
        if unknown {
            assert!(usage.get("cache_write_1h_tokens").is_none());
            assert_eq!(usage["cache_write_tokens"], 10);
        } else {
            assert_eq!(usage["cache_write_1h_tokens"], 5);
            assert_eq!(usage["cache_write_tokens"], 9);
        }
    }
}

#[test]
fn malformed_counts_are_bounded_and_empty_hops_vanish() {
    let mut meter = Meter::default();
    meter.begin(&json!({"runtime":"antigravity"}));
    meter.record(&json!({"usage":{"input":"-1","cached":8,"output":"invalid"}}));
    assert!(meter.finish(ALL).is_none());

    let mut meter = Meter::default();
    meter.begin(&json!({"runtime":"antigravity","model":"界".repeat(133)}));
    meter.record(&json!({"usage":{"input":4.9,"cached":8,"output":-1}}));
    meter.record(&json!({"usage":{"input":"6","cache_write":7,"cache_write_1h":9}}));
    let usage = meter.finish(ALL).unwrap();
    assert_eq!(usage["input_tokens"], 0);
    assert_eq!(usage["cached_tokens"], 8);
    assert_eq!(usage["cache_write_tokens"], 2);
    assert_eq!(usage["cache_write_1h_tokens"], 2);
    assert_eq!(usage["output_tokens"], 0);
    assert_eq!(usage["model"], "界".repeat(120));

    let mut meter = Meter::default();
    for runtime in ["claude", "pi"] {
        meter.begin(&json!({"runtime":runtime}));
        meter.record(&json!({"usage":{"output":u64::MAX,"requests":[[0,0,u64::MAX]]}}));
    }
    let usage = meter.finish(ALL).unwrap();
    assert_eq!(usage["output_tokens"], 1_000_000_000_000u64);
    assert_eq!(usage["segments"][1]["requests"][0][2], 1_000_000_000);
}

#[test]
fn request_limit_preserves_order_and_keeps_counting_later_increments() {
    let mut meter = Meter::default();
    meter.begin(&json!({"runtime":"pi"}));
    meter.record(&json!({"usage":{"output":1,"requests":[["7",3.7,-4,8],null]}}));
    let more: Vec<_> = (1..=2_010).map(|n| [n, 0, 1]).collect();
    meter.record(&json!({"usage":{"output":2010,"requests":more}}));
    meter.record(&json!({"usage":{"output":4,"requests":[[0,0,4]]}}));
    let usage = meter.finish(ALL).unwrap();
    let rows = usage["segments"][0]["requests"].as_array().unwrap();
    assert_eq!(rows.len(), 2000);
    assert_eq!(rows[0], json!([7, 3, 0, 1]));
    assert_eq!(rows[1], json!([0, 0, 0]));
    assert_eq!(rows[1999], json!([1998, 0, 1]));
    assert_eq!(usage["output_tokens"], 2015);
}

#[test]
fn sign_in_requires_a_matching_marker_and_key_sources_override_it() {
    assert_eq!(
        billing_for("codex", "SIGNED IN via ChatGPT"),
        "subscription"
    );
    assert_eq!(billing_for("claude", "Signed in"), "subscription");
    assert_eq!(billing_for("pi", "Signed in"), "api");
    assert_eq!(billing_for("antigravity", "Signed in"), "api");
    assert_eq!(billing_for("codex", "Signed in"), "api");
    assert_eq!(billing_for("claude", "Not signed in"), "api");
    for key in ["API key", "API_KEY", "apiKey", "api-key"] {
        let detail = format!("Signed in with ChatGPT using {key}");
        assert_eq!(billing_for("codex", &detail), "api");
    }
    let mut meter = Meter::default();
    meter.begin(&json!({"runtime":"claude","source":"bot","synthetic_sign_in":"Signed in"}));
    meter.record(&json!({"usage":{"output":1}}));
    let usage = meter.finish(ALL).unwrap();
    assert_eq!(usage["billing"], "api");
    assert!(usage.get("synthetic_sign_in").is_none());
}
