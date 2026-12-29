//! Synthetic labels only. The test names refer to runner-rs/src/redact.rs
//! at c4cf6bd113. The E-607 cases use fresh inputs with the same encodings.
use base64::{Engine, engine::general_purpose};
use runner_rust::redaction::{FileDecision, Redactor};
use serde_json::json;
use std::{borrow::Cow, io::Read};

const MASK: &str = "••••";
const ART: &str = "paper/kite\"é";

fn wide(text: &str, little: bool) -> Vec<u8> {
    if little {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        text.encode_utf16().flat_map(u16::to_be_bytes).collect()
    }
}

#[test]
fn each_shared_encoded_case_is_masked_or_left_out_and_logs_show_the_mark() {
    let filter = Redactor::new([ART]);
    let escaped = r#"paper/kite\"\u00e9"#;
    let slashed = r#"paper\/kite\"\u00e9"#;
    let all = r"\u0070\u0061\u0070\u0065\u0072\u002F\u006B\u0069\u0074\u0065\u0022\u00E9";
    for (id, body) in [("A1", escaped), ("A2", slashed), ("A3", all)] {
        let input = format!("{{\"paper\":\"{body}\"}}\n");
        assert_eq!(
            filter.file(input.as_bytes()).unwrap(),
            FileDecision::Replace("{\"paper\":\"••••\"}\n".as_bytes().to_vec()),
            "{id}"
        );
    }
    for (id, data) in [
        ("B1", wide(&format!("\u{feff}tag: {ART}"), true)),
        ("B2", wide(&format!("tag: {ART}"), false)),
        ("C2", wide(&format!("tag=\n{ART}\n"), true)),
        ("D1", format!("opaque\0{ART}").into_bytes()),
    ] {
        assert_eq!(
            filter.file(data.as_slice()).unwrap(),
            FileDecision::Omit,
            "{id}"
        );
    }
    for (id, prefix) in [("C1", "tag=\n"), ("E1", "# demo\nAuthorization: Bearer ")] {
        let line = format!("{prefix}{ART}\n");
        assert_eq!(
            filter.file(line.as_bytes()).unwrap(),
            FileDecision::Replace(format!("{prefix}{MASK}\n").into_bytes()),
            "{id}"
        );
    }
    assert_eq!(
        filter.file("ordinary note".as_bytes()).unwrap(),
        FileDecision::Clean,
        "N1"
    );
    let mapped: String = wide(ART, true).into_iter().map(char::from).collect();
    assert_eq!(
        filter.text(&format!("note \"{escaped}\"")),
        "note \"••••\"",
        "L1"
    );
    assert_eq!(filter.text(&format!("log {mapped}")), "log ••••", "L2");
}

#[test]
fn a_secret_is_masked_in_every_form_and_short_or_common_values_are_not() {
    let tag = "ab? c+/🎈";
    let filter = Redactor::new([
        tag,
        "  desk:green-paper  ",
        "tiny",
        "LocalHost",
        "abababab",
        "跳跳風箏",
    ]);
    for form in [
        "ab%3F%20c%2B%2F%F0%9F%8E%88",
        "ab%3F+c%2B%2F%F0%9F%8E%88",
        r"ab? c+\/\ud83c\udf88",
        r"ab? c+/\uD83C\uDF88",
        "desk:green-paper",
        "green-paper",
        tag,
    ] {
        assert_eq!(filter.text(form), MASK);
    }
    for alphabet in [
        general_purpose::STANDARD,
        general_purpose::URL_SAFE,
        general_purpose::STANDARD_NO_PAD,
        general_purpose::URL_SAFE_NO_PAD,
    ] {
        assert_eq!(filter.text(&alphabet.encode(tag)), MASK);
    }
    let unchanged = "LocalHost tiny abababab 跳跳風箏";
    assert_eq!(filter.text(unchanged), unchanged);
}

#[test]
fn a_secret_inside_a_nested_string_is_masked_and_a_value_without_one_comes_back_as_it_was() {
    let filter = Redactor::new(["green-paper"]);
    let original = json!({"green-paper": [17, {"nested":"x green-paper y"}, null, true]});
    let expected = json!({"green-paper": [17, {"nested":"x •••• y"}, null, true]});
    assert_eq!(*filter.json(&original), expected);
    assert!(matches!(filter.json(&expected), Cow::Borrowed(_)));
    assert!(matches!(filter.text("clean"), Cow::Borrowed(_)));
    assert_eq!(original["green-paper"][1]["nested"], "x green-paper y");
}

#[test]
fn a_typed_code_is_masked_as_a_whole_number_only() {
    let mut filter = Redactor::default();
    for item in [" 123456 ", "34567", "letters", "②②②②②②"] {
        filter.number(item);
    }
    assert_eq!(
        filter.text("123456! x123456x 1234567 1123456 34567 letters ②②②②②②"),
        "••••! x••••x 1234567 1123456 34567 letters ②②②②②②"
    );
    assert_eq!(
        *filter.json(&json!([123456, "123456"])),
        json!([123456, MASK])
    );
    assert_eq!(
        filter.bytes(b"\xff123456"),
        [&[255][..], MASK.as_bytes()].concat()
    );
    assert_eq!(filter.file(&b"123456"[..]).unwrap(), FileDecision::Clean);
    for n in 100000..100032 {
        filter.number(&n.to_string());
    }
    filter.number("100000");
    filter.number("100032");
    assert_eq!(
        filter.text("123456 100000 100001 100032"),
        "123456 •••• 100001 ••••"
    );
}

#[test]
fn browser_values_include_codes_without_changing_their_text_matching() {
    let mut filter = Redactor::default();
    filter.typed("aaaa");
    filter.number("000001");
    assert_eq!(
        filter.browser_values().collect::<Vec<_>>(),
        ["aaaa", "000001"]
    );
    assert_eq!(filter.text("aaaa 000001 0000012"), "•••• •••• 0000012");
}

#[test]
fn a_short_login_value_is_masked_and_other_short_secrets_are_not() {
    let mut filter = Redactor::new(["kite"]);
    assert_eq!(filter.text("kite"), "kite");
    filter.typed("kite");
    filter.typed("red");
    filter.typed("ab\ncd");
    assert_eq!(filter.text("kite red ab\ncd"), "•••• red ab\ncd");
    filter.add("other-colour");
    assert_eq!(filter.text("kite other-colour"), "•••• ••••");
}

#[test]
fn secrets_that_begin_alike_are_each_masked_whole_and_a_near_miss_is_left() {
    let stem = "paper-plane/".repeat(40);
    let red = format!("{stem}red");
    let blue = format!("{stem}blue");
    let filter = Redactor::new([red.as_str(), blue.as_str()]);
    assert_eq!(
        filter.text(&format!("{blue}{red}{stem}blu")),
        format!("{MASK}{MASK}{stem}blu")
    );
}

#[test]
fn whole_secrets_are_found_exactly_as_one_automaton_over_every_byte_finds_them() {
    let short = "blue-kite";
    let long = "blue-kite-green";
    for order in [[short, long], [long, short]] {
        let mut filter = Redactor::new(order);
        filter.add("kite-green-paper");
        assert_eq!(
            filter.text("blue-kite-green-paperblue-kite"),
            "••••-paper••••"
        );
    }

    // Exhaustive triples of exact, adjacent and partial labels. Compare
    // with a character-by-character search independent of the index.
    for width in [8, 31, 32, 33, 64] {
        let stem = format!("ink{}", "-".repeat(width - 3));
        let longer = format!("{stem}quill");
        let labels = [stem.as_str(), longer.as_str(), "quill-pen"];
        let filter = Redactor::new(labels);
        let pieces = [labels[0], labels[1], labels[2], &stem[..width - 1], "-pen"];
        for a in pieces {
            for b in pieces {
                for c in pieces {
                    let line = [a, b, c].concat();
                    let mut suffix = line.as_str();
                    let mut expected = String::new();
                    while !suffix.is_empty() {
                        let hit = labels
                            .iter()
                            .filter(|label| suffix.starts_with(**label))
                            .map(|label| label.len())
                            .max();
                        if let Some(size) = hit {
                            expected.push_str(MASK);
                            suffix = &suffix[size..];
                        } else {
                            expected.push_str(&suffix[..1]);
                            suffix = &suffix[1..];
                        }
                    }
                    assert_eq!(filter.text(&line), expected);
                }
            }
        }
    }
}

#[test]
fn a_non_ascii_secret_in_utf16_bytes_is_masked_before_decoding() {
    let filter = Redactor::new([ART]);
    for little in [true, false] {
        let data = [b"\xff!".as_slice(), &wide(ART, little), b"\xfe"].concat();
        assert_eq!(
            filter.bytes(&data),
            [b"\xff!".as_slice(), MASK.as_bytes(), b"\xfe"].concat()
        );
    }
}

#[test]
fn a_utf16_file_whose_first_nul_is_late_is_left_out_in_both_byte_orders() {
    let filter = Redactor::new([ART]);
    for little in [true, false] {
        let file = wide(&format!("{}{ART}", "遊".repeat(4010)), little);
        assert!(!file[..8000].contains(&0));
        assert_eq!(filter.file(&file[..]).unwrap(), FileDecision::Omit);
    }
}

#[test]
fn a_50_mb_file_is_scanned_and_rewritten_across_chunk_boundaries() {
    let filter = Redactor::new([ART]);
    let start = 49_999_970;
    let input = std::io::repeat(b'.')
        .take(start)
        .chain(&ART.as_bytes()[..5])
        .chain(&ART.as_bytes()[5..])
        .chain(std::io::repeat(b'.').take(30 - ART.len() as u64));
    let FileDecision::Replace(out) = filter.file(input).unwrap() else {
        panic!("expected a masked text file")
    };
    assert_eq!(out.len(), 50_000_000 - ART.len() + MASK.len());
    assert!(out[start as usize..].starts_with(MASK.as_bytes()));
    drop(out);
    let oversize = ART.as_bytes().chain(std::io::repeat(b'.'));
    assert_eq!(filter.file(oversize).unwrap(), FileDecision::Omit);
}

#[tokio::test]
async fn watcher_masks_before_the_byte_limit_and_event_extraction() -> anyhow::Result<()> {
    use axum::{Json, Router, routing::post};
    use runner_rust::{hub::Hub, services::Services};

    let app = Router::new().route(
        "/api/v2/runners/watchers",
        post(|| async { Json(json!({})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir()?;
    let mut services = Services::new(root.path(), hub)?;
    let mut output =
        "tico-event {\"op\":\"task\",\"key\":\"case\",\"title\":\"paper%2Fkite blue\"}\n"
            .to_string();
    output.push_str(&".".repeat(256 * 1024 - output.len() - 7));
    output.push_str("paper%2Fkite outside-the-report");
    let assignments = json!([{
        "bot":"demo",
        "config":{"runtime":"pi","watchers":[{"name":"note","run":"fixture","every":60}]},
        "watcher_results":{"note":{"output":output, "redact":["paper","paper/kite","blue"]}}
    }]);
    let report = services.tick(&assignments).await?;
    server.abort();
    let row = &report["watchers"][0];
    assert_eq!(row["events"][0]["title"], "[redacted] [redacted]");
    let tail = row["output"].as_str().unwrap();
    assert!(tail.ends_with("...[redacted]"));
    assert!(!tail.contains("paper") && !tail.contains("outside"));
    Ok(())
}

#[test]
fn acp_masks_an_encoded_marker_before_trimming_the_question() {
    use runner_rust::providers::{Adapter, Effect};

    let config = json!({"env":{"EXAMPLE_TOKEN":"paper/kite"}});
    let mut adapter = Adapter::new("agy", config).unwrap();
    adapter.begin("demo");
    adapter.receive(json!({"id":1,"result":{"agentInfo":{"version":"1.5.2"}}}));
    adapter.receive(json!({"id":2,"result":{}}));
    adapter.receive(json!({"id":3,"result":{"sessionId":"demo"}}));
    let prompt = format!("{}paper%2Fkite?", "葉 ".repeat(245));
    let effects = adapter.receive(json!({"id":"ask","method":"session/elicitation",
        "params":{"message":prompt}}));
    let [Effect::Event(delta), Effect::Write(answer)] = &effects[..] else {
        panic!("expected a cancelled question")
    };
    assert_eq!(answer["result"]["action"], "cancel");
    let text = delta["text"].as_str().unwrap();
    assert!(text.contains("[redacted]"));
    assert!(!text.contains("paper"));
}

#[test]
fn file_boundaries_keep_unrelated_bytes_and_omit_residual_forms() {
    let mut filter = Redactor::new([ART]);
    filter.number("123456");
    let wrapped = format!("x{ART} 123456");
    for i in 0..=wrapped.len() {
        let (a, b) = wrapped.as_bytes().split_at(i);
        let stream = b"\xff".as_slice().chain(a).chain(b);
        assert_eq!(
            filter.file(stream).unwrap(),
            FileDecision::Replace([b"\xffx".as_slice(), "•••• ••••".as_bytes()].concat())
        );
    }
    let latin1 = b"paper/kite\"\xe9";
    assert_eq!(filter.file(&latin1[..]).unwrap(), FileDecision::Omit);
    assert_eq!(
        filter.file(b"\0ordinary".as_slice()).unwrap(),
        FileDecision::Clean
    );
    let mut residual = Redactor::new(["paper-boat"]);
    residual.typed(MASK);
    assert_eq!(
        residual.file(&b"paper-boat"[..]).unwrap(),
        FileDecision::Omit
    );
}
