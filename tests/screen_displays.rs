//! Display selection over a described computer, then through a managed runner.
//! There are no X servers, lock files or processes behind any of these numbers.
use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::stream;
use runner_rust::{
    integrations::{DisplayClaim, DisplayFixture, DisplayHolder, DisplaySocket},
    state::Config,
    supervisor,
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::mpsc, task::yield_now, time::advance};

const PID: i32 = 4321;

fn lock(pid: i32) -> DisplayClaim {
    DisplayClaim {
        lock: Some(format!("{pid:>10}\n")),
        socket: DisplaySocket::Absent,
    }
}

fn computer(claims: impl IntoIterator<Item = (u32, DisplayClaim)>) -> DisplayFixture {
    DisplayFixture {
        displays: claims.into_iter().collect(),
        processes: [(PID, Some("Xorg".into()))].into(),
        ..Default::default()
    }
}

fn asking(display: &str, mut fixture: DisplayFixture) -> DisplayFixture {
    fixture.display = Some(display.into());
    fixture
}

#[test]
fn an_override_must_be_a_colon_and_up_to_five_digits() {
    for (text, expected) in [
        ("", 99),
        ("  ", 99),
        (":101", 101),
        (" :0 ", 0),
        (":99999", 99999),
    ] {
        let fixture = asking(text, computer([]));
        assert_eq!(fixture.choose(), Ok(expected), "{text:?}");
    }
    for text in [
        "junk",
        "101",
        ":",
        ":1a",
        ":-1",
        ":+1",
        ": 1",
        ":101.0",
        "localhost:101",
        ":123456",
    ] {
        assert_eq!(
            asking(text, computer([])).choose().unwrap_err(),
            "TICO_SCREEN_DISPLAY is not a display: write a colon and a number, like :101",
            "{text:?}"
        );
    }
}

#[test]
fn live_locks_and_served_sockets_are_passed_over() {
    let served = |socket| DisplayClaim { lock: None, socket };
    let fixture = computer([
        (99, lock(PID)),
        (100, served(DisplaySocket::Served)),
        (101, served(DisplaySocket::Abstract)),
        (102, served(DisplaySocket::Unverified)),
    ]);
    assert_eq!(fixture.choose(), Ok(103));
    let holder = fixture.holder(99).unwrap();
    assert_eq!(holder.pid, Some(PID));
    assert_eq!(holder.name.as_deref(), Some("Xorg"));
    for n in 100..=102 {
        assert_eq!(fixture.holder(n), Some(DisplayHolder::default()));
    }
}

#[test]
fn stale_or_unreadable_claims_leave_a_display_free() {
    let mut claims = vec![lock(PID + 1), lock(0), lock(-1), DisplayClaim::default()];
    for text in ["", "junk", "99999999999"] {
        claims.push(DisplayClaim {
            lock: Some(text.into()),
            ..Default::default()
        });
    }
    for mut claim in claims {
        claim.socket = DisplaySocket::Stale;
        let mut fixture = computer([(99, claim.clone())]);
        assert_eq!(fixture.holder(99), None, "{claim:?}");
        assert_eq!(fixture.choose(), Ok(99), "{claim:?}");
        // A served socket holds the display whatever the lock says.
        fixture.displays.get_mut(&99).unwrap().socket = DisplaySocket::Served;
        assert_eq!(fixture.holder(99), Some(DisplayHolder::default()));
        assert_eq!(fixture.choose(), Ok(100), "{claim:?}");
    }
}

#[test]
fn an_override_never_searches_and_names_the_holder() {
    let fixture = asking(":101", computer([(99, lock(PID))]));
    assert_eq!(fixture.choose(), Ok(101));
    let fixture = asking(":101", computer([(101, lock(PID))]));
    assert_eq!(
        fixture.choose().unwrap_err(),
        "Display :101 is in use by another X server (Xorg, pid 4321). Stop it or set TICO_SCREEN_DISPLAY to a free display."
    );
}

#[test]
fn a_holder_is_described_only_as_far_as_it_is_known() {
    let reason = |name: Option<&str>| {
        let mut fixture = asking(":99", computer([(99, lock(PID))]));
        fixture.processes.insert(PID, name.map(str::to_owned));
        fixture.choose().unwrap_err()
    };
    let text = |who: &str| {
        format!(
            "Display :99 is in use by another X server{who}. Stop it or set TICO_SCREEN_DISPLAY to a free display."
        )
    };
    assert_eq!(reason(Some("Xvfb\n")), text(" (Xvfb, pid 4321)"));
    assert_eq!(reason(None), text(" (pid 4321)"));
    assert_eq!(reason(Some(" ")), text(" (pid 4321)"));
    assert_eq!(DisplayHolder::default().reason(99), text(""));

    // The hub keeps 200 characters.
    let mut fixture = asking(":99999", computer([(99999, lock(4_194_304))]));
    fixture.processes.insert(4_194_304, Some("x".repeat(40)));
    let longest = fixture.choose().unwrap_err();
    assert!(longest.contains(&format!("({}, pid 4194304)", "x".repeat(15))));
    assert!(longest.len() <= 200, "{}", longest.len());
}

#[test]
fn a_full_range_says_so_and_an_override_can_leave_it() {
    let fixture = computer((99..=120).map(|n| (n, lock(PID))));
    assert_eq!(
        fixture.choose().unwrap_err(),
        "Displays :99 to :120 are all in use by other X servers. Stop one or set TICO_SCREEN_DISPLAY to a free display."
    );
    assert_eq!(asking(":121", fixture).choose(), Ok(121));
}

#[test]
fn a_display_is_ours_only_when_its_lock_names_our_server() {
    let claim = lock(PID);
    assert!(claim.owned_by(Some(PID)));
    assert!(!claim.owned_by(Some(PID + 1)));
    assert!(!claim.owned_by(None));
    assert!(!DisplayClaim::default().owned_by(Some(PID)));
    assert!(!DisplayClaim::default().owned_by(None));
}

#[test]
fn turn_displays_are_on_unless_the_setting_says_off() {
    let enabled = |text: Option<&str>| {
        let mut fixture = computer([]);
        fixture.turn_displays = text.map(str::to_owned);
        fixture.turn_displays_enabled()
    };
    for on in [None, Some(""), Some("1"), Some("other")] {
        assert!(enabled(on), "{on:?}");
    }
    for off in ["0", "false", "FALSE", " off ", "no"] {
        assert!(!enabled(Some(off)), "{off}");
    }
}

#[test]
fn only_true_or_a_well_formed_object_describes_a_computer() {
    let read = |value: Value| DisplayFixture::from_setting(&value);
    assert_eq!(read(json!(true)), Some(DisplayFixture::default()));
    assert_eq!(read(json!({})), Some(DisplayFixture::default()));
    let fixture = read(json!({
        "display":":101", "processes":{"4321":"Xorg","4322":null},
        "displays":{"101":{"lock":"4321\n","socket":"stale"}},
        "main_start":{"observed":{"pid":7,"claim":{"lock":"7","socket":"served"}}},
        "turn_start":"ready", "server_run":2
    }))
    .unwrap();
    assert_eq!(fixture.holder(101).unwrap().pid, Some(PID));
    assert_eq!(fixture.processes[&4322], None);
    for bad in [
        json!(null),
        json!(false),
        json!("true"),
        json!(1),
        json!([]),
        json!({"socket_path":"/x"}),
        json!({"displays":{"main":{}}}),
        json!({"displays":{"99":{"socket":"open"}}}),
    ] {
        assert_eq!(read(bad.clone()), None, "{bad}");
    }
}

#[derive(Default)]
struct Lab {
    stream: Option<mpsc::UnboundedReceiver<String>>,
    beats: Vec<Value>,
    polls: usize,
    opened: usize,
    closed: usize,
}

type Shared = Arc<Mutex<Lab>>;

async fn hub(State(shared): State<Shared>, uri: Uri, body: Bytes) -> Response {
    let mut lab = shared.lock().unwrap();
    let data = match uri.path() {
        "/api/v2/runners/me/events" => {
            let Some(rx) = lab.stream.take() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let events = stream::unfold(rx, |mut rx| async move {
                Some((Ok::<_, Infallible>(rx.recv().await?), rx))
            });
            return (
                [("content-type", "text/event-stream")],
                Body::from_stream(events),
            )
                .into_response();
        }
        "/api/v2/runners/assignments" => json!([]),
        "/api/v2/runners/desired" => json!({"features":{"screen_v1":true}}),
        "/api/v2/runners/heartbeat" => {
            lab.beats.push(serde_json::from_slice(&body).unwrap());
            json!({})
        }
        "/api/v2/jobs/claim" => json!({"attempt":null}),
        "/api/v2/runners/me/screen/sessions" => {
            lab.polls += 1;
            json!({"sessions":[{"session_id":"main"},{"session_id":"other","display":":99"}]})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(data).into_response()
}

// The viewer never answers the banner, so the stream stays open until the
// runner ends it.
async fn view(State(shared): State<Shared>, ws: WebSocketUpgrade) -> Response {
    shared.lock().unwrap().opened += 1;
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
        shared.lock().unwrap().closed += 1;
    })
}

// Loopback messages need the paused runtime to stay runnable.
async fn until(shared: &Shared, ready: impl Fn(&Lab) -> bool) {
    let start = Instant::now();
    while !ready(&shared.lock().unwrap()) {
        assert!(start.elapsed() < Duration::from_secs(10), "screen stalled");
        yield_now().await;
    }
}

fn offered(beat: &Value) -> bool {
    let names = beat["capabilities"].as_array().unwrap();
    names.iter().any(|name| name == "screen_v1")
}

#[tokio::test(start_paused = true)]
async fn managed_offer_follows_the_chosen_display() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let (send, rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Lab {
        stream: Some(rx),
        ..Lab::default()
    }));
    let app = Router::new()
        .route("/api/v2/runners/me/screen/{id}/ws", get(view))
        .fallback(hub)
        .with_state(shared.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir()?;
    let path = root.path().join("runner.json");
    let configure = |fixture: Value| {
        let body = json!({"synthetic":true,"url":url,"screen":true,
            "integrations":{"screen_fixture":fixture}});
        std::fs::write(&path, body.to_string()).unwrap();
    };
    let taken = |run: u64| {
        json!({"display":":101","server_run":run,"processes":{"4321":"Xorg"},
            "displays":{"101":{"lock":"      4321\n","socket":"served"}}})
    };
    configure(taken(0));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let run = supervisor::run(Config::open(&path)?, false, async {
        let _ = stopped.await;
    });
    tokio::pin!(run);
    // Wait for a check-in after this change that carries the expected report.
    // One already on its way may still show the previous state.
    let check = async |fixture: Value, expected: Option<Value>| {
        let before = shared.lock().unwrap().beats.len();
        configure(fixture);
        send.send("event: runner\ndata: {\"kind\":\"capacity\"}\n\n".into())
            .unwrap();
        let available = expected.as_ref().is_some_and(|r| r["available"] == true);
        until(&shared, |lab| {
            lab.beats[before..].iter().any(|beat| {
                beat["readiness"].get("screen") == expected.as_ref() && offered(beat) == available
            })
        })
        .await;
    };
    let down = |reason: &str| Some(json!({"available":false,"reason":reason}));
    let up = || Some(json!({"available":true,"width":1440,"height":900}));
    let exercise = async {
        until(&shared, |lab| !lab.beats.is_empty() && lab.stream.is_none()).await;
        if !cfg!(target_os = "linux") {
            check(taken(0), down("Linux only for now")).await;
            return;
        }
        let held = "Display :101 is in use by another X server (Xorg, pid 4321). Stop it or set TICO_SCREEN_DISPLAY to a free display.";
        check(taken(0), down(held)).await;
        assert_eq!(shared.lock().unwrap().polls, 0);
        check(json!({"display":":101"}), up()).await;
        until(&shared, |lab| lab.opened == 1).await;

        // Another server on our number matters only once ours has gone.
        check(taken(0), up()).await;
        assert_eq!(shared.lock().unwrap().closed, 0);
        check(taken(1), down(held)).await;
        until(&shared, |lab| lab.closed == 1).await;

        advance(Duration::from_secs(2)).await;
        check(json!({"server_run":1}), up()).await;
        until(&shared, |lab| lab.opened == 2).await;
        check(json!({"display":101}), None).await;
        until(&shared, |lab| lab.closed == 2).await;
        // The row naming the main display explicitly never got a stream.
        assert_eq!(shared.lock().unwrap().opened, 2);
    };
    let result = tokio::select! {
        done = &mut run => panic!("early supervisor exit: {done:?}"),
        _ = exercise => {
            stop.send(()).unwrap();
            run.await
        }
    };
    server.abort();
    result
}
