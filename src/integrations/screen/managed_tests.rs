//! Managed offers over a described computer. No display, socket or X server.
use super::*;

fn described(manager: &Integrations, fixture: Value) -> Value {
    let fixture = DisplayFixture::from_setting(&fixture).expect("valid fixture");
    manager.screen_displays(fixture);
    let features = json!({"screen_v1":true,"screen_displays_v1":true});
    manager.managed_screen(true, true, &features).unwrap()
}

fn grant(manager: &Integrations, rows: Value) {
    let state = &mut manager.0.state.lock().unwrap().screen;
    state.sessions = parse(&json!({"sessions":rows}), state);
}

fn setup() -> Result<(tempfile::TempDir, Integrations)> {
    let root = tempfile::tempdir()?;
    let manager = Integrations::new(Hub::new("http://127.0.0.1:10878")?, root.path())?;
    Ok((root, manager))
}

fn turn(bot: &str) -> Value {
    json!({"synthetic_integrations":{"screen":true,"bot":bot}})
}

#[tokio::test(start_paused = true)]
async fn a_lost_main_server_drops_its_grants_and_comes_back_elsewhere() -> Result<()> {
    let (_root, manager) = setup()?;
    let main = || manager.0.state.lock().unwrap().screen.displays.main();
    assert_eq!(described(&manager, json!(true))["available"], true);
    assert_eq!(main(), Some(99));
    grant(&manager, json!([{"session_id":"main"}]));
    manager.screen_session("main", 99, false)?;

    let taken = json!({"server_run":1,"processes":{"70":"Xorg"},
        "displays":{"99":{"lock":"70","socket":"served"}}});
    let down = json!({"available":false,"reason":"VNC is not running"});
    assert_eq!(described(&manager, taken.clone()), down);
    assert!(manager.screen_session("main", 99, false).is_err());
    grant(&manager, json!([{"session_id":"main"}]));
    assert_eq!(manager.screen_status(), None);

    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(described(&manager, taken)["available"], true);
    assert_eq!(main(), Some(100));
    grant(
        &manager,
        json!([{"session_id":"main"},{"session_id":"old","display":":99"}]),
    );
    manager.screen_session("main", 100, false)?;
    assert!(manager.screen_session("old", 99, false).is_err());
    Ok(())
}

#[tokio::test]
async fn turns_skip_held_displays_and_then_share_the_main_one() -> Result<()> {
    let (_root, manager) = setup()?;
    let held = json!({"displays":{"121":{"socket":"abstract"}}});
    described(&manager, held.clone());
    let own = manager.start_turn("one", &turn("ops")).await?;
    assert_eq!(own.environment()["SYNTHETIC_DISPLAY"], ":122");
    let named = json!([{"display":":122","bot":"ops"}]);
    assert_eq!(described(&manager, held)["displays"], named);

    let off = json!({"turn_displays":"off"});
    described(&manager, off.clone());
    let first = manager.start_turn("two", &turn("writer")).await?;
    let second = manager.start_turn("three", &turn("editor")).await?;
    for lease in [&first, &second] {
        assert_eq!(lease.environment()["SYNTHETIC_DISPLAY"], ":99");
    }
    // The shared display is the computer's own, so no bot is named for it.
    assert_eq!(described(&manager, off.clone())["displays"], named);
    grant(&manager, json!([{"session_id":"main"}]));
    drop(first);
    manager.screen_session("main", 99, false)?;
    drop(own);
    assert!(described(&manager, off).get("displays").is_none());
    manager.screen_session("main", 99, false)?;
    Ok(())
}

/// Needs the relay to treat `NoDisplay` as a turn without a display.
#[tokio::test]
async fn a_turn_runs_without_a_display_while_the_main_one_is_unavailable() -> Result<()> {
    let (_root, manager) = setup()?;
    let report = described(
        &manager,
        json!({"display":":101","displays":{"101":{"socket":"served"}}}),
    );
    assert_eq!(report["available"], false);
    let lease = manager.start_turn("one", &turn("ops")).await?;
    assert!(!lease.environment().contains_key("SYNTHETIC_DISPLAY"));
    assert!(lease.environment().contains_key("SYNTHETIC_RELAY_URL"));
    drop(lease);
    assert_eq!(described(&manager, json!(true))["available"], true);
    let lease = manager.start_turn("two", &turn("ops")).await?;
    assert_eq!(lease.environment()["SYNTHETIC_DISPLAY"], ":121");
    Ok(())
}
