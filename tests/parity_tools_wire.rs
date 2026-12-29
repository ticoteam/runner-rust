//! Managed tool elicitation, MCP table/validation edge cases, and Hub wire
//! schema unknown-field tolerance and refusal parsing.
use anyhow::Result;
use runner_rust::{
    hub::{Ack, Claim, Heartbeat, Hub, Place, Refusal, Renewal, Signal},
    integrations::mcp,
    providers::{Adapter, Effect},
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use tokio::net::TcpListener;

fn elicitation_result(host: &mut Adapter, params: Value) -> Value {
    let batch = host.receive(json!({
        "jsonrpc":"2.0", "id":"ask-1", "method":"mcpServer/elicitation/request",
        "params":params
    }));
    let [Effect::Write(frame)] = batch.as_slice() else {
        panic!("expected single write, got {batch:?}");
    };
    assert_eq!(frame["id"], "ask-1");
    frame["result"].clone()
}

#[test]
fn codex_mcp_elicitation_approves_once_and_cancels_persistent_or_url_prompts() -> Result<()> {
    let mut host = Adapter::new("codex", json!({}))?;
    host.begin("hello");
    let form = |host: &mut Adapter, schema: Value| {
        elicitation_result(
            host,
            json!({
                "threadId":"th-1", "serverName":"codex_apps", "mode":"form",
                "message":"Allow tool?", "requestedSchema":schema
            }),
        )
    };

    // Approve-once + remember:false + safe default + optional numeric field omitted.
    let expected = json!({
        "action":"accept",
        "content":{"decision":"allow_once","remember":false,"note":"from Tico"}
    });
    assert_eq!(
        form(
            &mut host,
            json!({
                "type":"object",
                "properties":{
                    "decision":{"type":"string","oneOf":[
                        {"const":"allow_for_session","title":"Allow for this session"},
                        {"const":"allow_once","title":"Allow once"},
                        {"const":"deny","title":"Deny"}
                    ]},
                    "remember":{"type":"boolean","title":"Always allow"},
                    "note":{"type":"string","default":"from Tico"},
                    "count":{"type":"number"}
                },
                "required":["decision","remember"]
            })
        ),
        expected
    );

    // Every approve-once variant is recognized.
    for value in ["Approve", " accept this time ", "ONCE", "allow-once-only"] {
        let schema = json!({"properties":{"x":{"type":"string","enum":["no",value]}}});
        assert_eq!(
            form(&mut host, schema)["content"]["x"],
            json!(value),
            "{value}"
        );
    }

    // Only a persistent option on a required field -> cancel.
    assert_eq!(
        form(
            &mut host,
            json!({
                "properties":{"x":{"type":"string","enum":["always_allow","no"]}},
                "required":["x"]
            })
        ),
        json!({"action":"cancel"})
    );

    // A default that persists approval is never sent.
    assert_eq!(
        form(
            &mut host,
            json!({
                "properties":{"decision":{"type":"string",
                    "enum":["allow_for_session","decline"],"default":"allow_for_session"}},
                "required":["decision"]
            })
        ),
        json!({"action":"cancel"})
    );

    // A free-text default mentioning "session" is not an enum approval option.
    assert_eq!(
        form(
            &mut host,
            json!({
                "properties":{"note":{"type":"string","default":"session notes"}},
                "required":["note"]
            })
        ),
        json!({"action":"accept","content":{"note":"session notes"}})
    );

    // URL prompts and non-form prompts cancel.
    let url_req = json!({"mode":"url","url":"https://auth.invalid/"});
    assert_eq!(
        elicitation_result(&mut host, url_req),
        json!({"action":"cancel"})
    );
    assert_eq!(
        elicitation_result(&mut host, json!({})),
        json!({"action":"cancel","content":null})
    );
    Ok(())
}

#[test]
fn mcp_plan_trims_urls_validates_headers_and_merges_codex_tables_safely() -> Result<()> {
    let relay = "http://127.0.0.1:12345";
    let granted = BTreeSet::from(["LINEAR_KEY".to_owned()]);
    let padded = json!({
        "service":"linear", "env":"LINEAR_KEY",
        "mcp":{
            "url":" https://mcp.linear.invalid/mcp ",
            "headers":{"X-Key":"${LINEAR_KEY}"}
        }
    });
    let plan = mcp::plan(&[padded], &granted, &["http"], relay)?;
    assert_eq!(
        plan.servers["linear"]["url"],
        "http://127.0.0.1:12345/tools/linear"
    );
    assert_eq!(
        plan.servers["linear"]["headers"]["X-Key"],
        "${SYNTHETIC_MCP_GRANT}"
    );

    // Reject internal whitespace, non-https, query strings, hop-by-hop headers,
    // literal secrets, and foreign placeholders.
    for bad in [
        json!({"service":"a","env":"LINEAR_KEY","mcp":{"url":"https://a.invalid/m cp"}}),
        json!({"service":"a","env":"LINEAR_KEY","mcp":{"url":"http://a.invalid/mcp"}}),
        json!({"service":"a","env":"LINEAR_KEY","mcp":{"url":"https://a.invalid/mcp?k=1"}}),
        json!({
            "service":"a", "env":"LINEAR_KEY",
            "mcp":{"url":"https://a.invalid/mcp","headers":{"Host":"x"}}
        }),
        json!({
            "service":"a", "env":"LINEAR_KEY",
            "mcp":{"url":"https://a.invalid/mcp","headers":{"X-Key":"Bearer sk-abcdefghijklmnop"}}
        }),
        json!({
            "service":"a", "env":"LINEAR_KEY",
            "mcp":{"url":"https://a.invalid/mcp","headers":{"X-Key":"$HOME"}}
        }),
    ] {
        assert!(mcp::plan(&[bad], &granted, &["http"], relay).is_err());
    }

    // Merging Codex MCP tables never overwrites `tico` or existing `bot_*` entries.
    let mut tables = Map::new();
    for name in ["tico", "bot_linear", "linear"] {
        tables.insert(name.to_owned(), json!({"stub":name}));
    }
    let linear_url = json!({"url":"http://127.0.0.1:12345/tools/linear"});
    let tico_url = json!({"url":"http://127.0.0.1:12345/tools/tico"});
    let mut remote = Map::new();
    remote.insert("linear".to_owned(), linear_url.clone());
    remote.insert("tico".to_owned(), tico_url.clone());
    mcp::merge_codex_tables(&mut tables, remote);
    assert_eq!(tables["tico"], json!({"stub":"tico"}));
    assert_eq!(tables["bot_linear"], json!({"stub":"bot_linear"}));
    assert_eq!(tables["linear"], json!({"stub":"linear"}));
    assert_eq!(tables["bot_linear_2"], linear_url);
    assert_eq!(tables["bot_tico"], tico_url);
    Ok(())
}

#[tokio::test]
async fn hub_wire_types_tolerate_unknown_fields_and_refusals_classify_errors() -> Result<()> {
    // Unknown future fields must not break any wire response decoder.
    let beat: Heartbeat = serde_json::from_value(json!({
        "start_places":true, "turns_at_once":4, "future_flag":{"nested":[1,2,3]}
    }))?;
    assert_eq!(beat.start_places, Some(true));
    assert_eq!(beat.turns_at_once, Some(4));

    let claim: Claim = serde_json::from_value(json!({
        "attempt":{"id":"a1","extra_future":true}, "unknown_top_level":"ignored"
    }))?;
    assert_eq!(claim.attempt.unwrap()["id"], "a1");

    let renewal: Renewal = serde_json::from_value(json!({
        "lease_seconds":45.0, "stop":false, "future_reason":"ok"
    }))?;
    assert_eq!(renewal.lease_seconds, Some(45.0));

    let place: Place = serde_json::from_value(json!({
        "reserved":true, "stop":false, "queue_position":2
    }))?;
    assert!(place.reserved);

    let ack: Ack = serde_json::from_value(json!({"ack_seq":9, "historical":false, "extra":1}))?;
    assert_eq!(ack.ack_seq, 9);

    let signal: Signal = serde_json::from_value(json!({
        "seq":5, "kind":"voice_inputs", "run_id":"a-9", "call_id":"c-1", "future_hint":true
    }))?;
    assert_eq!(signal.attempt_id.as_deref(), Some("a-9"));
    assert_eq!(signal.call_id.as_deref(), Some("c-1"));

    // Refusal parsing covers network errors, string envelopes, top-level detail, and extras.
    let net = Refusal::parse(0, json!({}));
    assert_eq!(net.code, "unavailable");
    assert!(net.retry());
    assert!(!net.lost());

    let plain = Refusal::parse(502, json!({"error":"upstream closed"}));
    assert_eq!(plain.code, "protocol");
    assert_eq!(plain.detail, "upstream closed");
    assert!(plain.retry());

    let stale = Refusal::parse(
        409,
        json!({"error":{"code":"stale_lease","detail":"expired","extra":42}}),
    );
    assert_eq!(stale.code, "stale_lease");
    assert_eq!(stale.detail, "expired");
    assert_eq!(stale.fields["extra"], 42);
    assert!(stale.lost());
    assert!(!stale.retry());

    // Live loopback network failure against a closed port reports retryable unavailable.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    drop(listener);
    let hub = Hub::new(&format!("http://{addr}"))?;
    let err = hub.post("jobs/claim", &json!({}), "k-1").await.unwrap_err();
    let refusal = err.downcast_ref::<Refusal>().expect("expected Refusal");
    assert_eq!((refusal.status, refusal.code.as_str()), (0, "unavailable"));
    assert!(refusal.retry());
    Ok(())
}
