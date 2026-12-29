use anyhow::Result;
use runner_rust::delivery::notices::{CATCH_UP, Notices, channels, reconnect};
use std::time::Duration;

#[test]
fn chunk_boundaries_utf8_multiline_and_reconnect() -> Result<()> {
    let mut events = Notices::default();
    let body = concat!(
        ":heartbeat\r\n\r\n",
        "event: ready\r\ndata: {\"seq\":2,\"release\":\"v1\"}\r\n\r\n",
        "event: runner\nid: 3\ndata: {\"kind\":\"work\",\ndata: \"bots\":[\"é\"]}\n\n",
    );
    let mut decoded = vec![];
    for byte in body.as_bytes() {
        decoded.extend(events.feed(&[*byte])?);
    }
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].channels, CATCH_UP);
    assert!(decoded[1].wakes_turn("é"));
    assert!(!decoded[1].wakes_turn("other"));
    assert_eq!(events.cursor(), Some("3"));
    assert!(events.live());
    events.feed(b"id: 4\nevent: runner\ndata: {")?;
    events.disconnect();
    assert!(!events.live());
    assert_eq!(events.cursor(), Some("3"));
    let resumed =
        events.feed(b"event: ready\ndata: {\"seq\":5,\"after\":3,\"release\":\"v1\"}\n\n")?;
    assert!(resumed[0].channels.is_empty());
    assert_eq!(events.cursor(), Some("3"));
    let upgrade =
        events.feed(b"event: ready\ndata: {\"seq\":5,\"after\":3,\"release\":\"v2\"}\n\n")?;
    assert_eq!(upgrade[0].channels, CATCH_UP);
    let restored =
        events.feed(b"event: ready\ndata: {\"seq\":1,\"after\":3,\"release\":\"v2\"}\n\n")?;
    assert_eq!(restored[0].channels, CATCH_UP);
    assert_eq!(events.cursor(), Some("1"));
    Ok(())
}

#[test]
fn channels_special_hints_unknown_kind_and_reset() -> Result<()> {
    assert_eq!(channels("work"), ["claim"]);
    assert_eq!(channels("credentials"), ["sync", "keys"]);
    assert_eq!(
        channels("subscription_refresh"),
        ["refresh", "claude_logins"]
    );
    assert_eq!(channels("importers"), ["importers"]);
    assert!(!channels("future").contains(&"keys"));
    let mut parser = Notices::default();
    let notices = parser.feed(concat!(
        "event: runner\ndata: {\"kind\":\"voice_inputs\",\"attempt_id\":\"a\",\"call_id\":\"c\"}\n\n",
        "event: runner\ndata: {\"kind\":\"pushed\"}\n\n",
        "event: runner\ndata: {\"kind\":\"new\"}\n\n",
        "event: reset\ndata: {}\n\n",
    ).as_bytes())?;
    assert!(notices[0].wakes_voice("a", "c"));
    assert!(!notices[0].wakes_voice("a", "other"));
    assert!(notices[1].channels.is_empty());
    assert!(notices[2].wakes_turn("any"));
    assert!(notices[3].wakes_voice("any", "any"));
    assert_eq!(notices[3].channels, CATCH_UP);
    assert!(
        parser
            .feed(b"id: 99\nevent: runner\ndata: bad\n\n")
            .is_err()
    );
    assert!(parser.cursor().is_none());
    Ok(())
}

#[test]
fn reconnect_caps_jitter_and_restarts_after_stability() {
    let s = Duration::from_secs;
    assert_eq!(reconnect(12, s(0), None, 0.), s(30));
    assert_eq!(reconnect(12, s(0), None, 1.), s(60));
    assert_eq!(reconnect(12, s(0), Some(s(25)), 1.), s(2));
    assert_eq!(reconnect(12, s(0), Some(s(90)), 1.), s(60));
    assert_eq!(reconnect(12, s(30), None, 1.), s(1));
    assert_eq!(reconnect(12, s(240), None, 1.), s(0));
}
