//! Only these two pages exist. A site is a label, never a location to fetch.
//! Text and file payloads are fixed samples. No account values enter a page.
use super::super::{Fixture, MAX_PAGES, Page, Session};
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};
use tokio::time::Instant;

const INDEX: &str = "https://browser.invalid/";
const DETAILS: &str = "https://browser.invalid/details";
const IDLE: Duration = Duration::from_secs(900);
const CAPACITY: usize = 8;

pub(super) struct Command {
    pub(super) id: String,
    pub(super) profile: String,
    deadline: Instant,
    action: Action,
}

enum Action {
    Refuse(&'static str),
    Close,
    Open(&'static str, bool),
    Event(&'static str, Value),
}

fn valid(profile: &str) -> bool {
    (1..=64).contains(&profile.len())
        && !profile.starts_with('-')
        && profile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl Command {
    pub(super) fn parse(id: &str, row: &Value, now: Instant) -> Self {
        let profile = row["profile"].as_str().filter(|s| valid(s));
        let lifetime = row["expires_in"].as_f64().unwrap_or(30.).clamp(0., 30.);
        let budget = Duration::from_secs_f64(lifetime).saturating_sub(Duration::from_millis(250));
        Self {
            id: id.into(),
            profile: profile.unwrap_or_default().into(),
            deadline: now + budget,
            action: if profile.is_none() || !row["value"].is_null() {
                Action::Refuse("bad_request")
            } else {
                action(row)
            },
        }
    }
}

fn action(row: &Value) -> Action {
    let args = &row["args"];
    let bad = Action::Refuse("bad_request");
    let Some(verb) = row["verb"].as_str() else {
        return bad;
    };
    let reference = args["ref"].as_str().filter(|s| s.chars().count() <= 40);
    match verb {
        "open" => {
            if !row["sites"]
                .as_array()
                .is_some_and(|sites| sites.iter().any(|site| site == "browser.invalid"))
            {
                return Action::Refuse("not_on_site");
            }
            let url = match args["url"].as_str().map(str::trim) {
                Some(INDEX) => INDEX,
                Some(DETAILS) => DETAILS,
                _ => return Action::Refuse("not_on_site"),
            };
            Action::Open(url, args["keep"] == true)
        }
        "close" => Action::Close,
        "read" => Action::Event("read", Value::Null),
        "screenshot" => Action::Event("screenshot", Value::Null),
        "download" => Action::Event("download", Value::Null),
        "upload" => {
            let data = match args["data"].as_str().map(str::trim) {
                Some("c2FtcGxl") => "c2FtcGxl",
                Some("ZGVtbw==") => "ZGVtbw==",
                _ => return bad,
            };
            let Some(name) = args["name"].as_str().filter(|s| s.chars().count() <= 255) else {
                return bad;
            };
            Action::Event("upload", json!({"ref":reference,"name":name,"data":data}))
        }
        "back" => Action::Event("back", Value::Null),
        "click" => Action::Event("click", json!({"ref":reference})),
        "input_click" => Action::Event(
            "input_click",
            json!({"x":args["x"].as_f64(),"y":args["y"].as_f64()}),
        ),
        "scroll" | "input_scroll" => Action::Event("scroll", json!({"dy":args["dy"].as_f64()})),
        "type" | "input_type" if matches!(args["text"].as_str(), Some("" | "sample" | "demo")) => {
            let event = if verb == "type" { "type" } else { "input_type" };
            Action::Event(
                event,
                json!({"ref":reference,"text":args["text"],"submit":args["submit"] == true}),
            )
        }
        "press" | "input_key" => match args["key"].as_str() {
            Some(key) if key.chars().count() <= 40 => Action::Event("press", json!({"key":key})),
            _ => bad,
        },
        _ => bad,
    }
}

fn page(url: &'static str) -> Page {
    let fixture: Fixture = serde_json::from_value(if url == INDEX {
        json!({"title":"Notebook","image":"/9j/2Q==","elements":[
            {"role":"textbox","label":"Topic","rect":[0,0,100,25]},
            {"role":"checkbox","label":"Pinned","rect":[0,40,25,25]},
            {"role":"link","label":"Details","href":DETAILS,"rect":[0,660,90,25]},
            {"role":"button","label":"Import","type":"file"}
        ]})
    } else {
        json!({"title":"Details","image":"/9j/2Q==",
            "elements":[{"role":"heading","label":"Sample note","level":1}],
            "downloads":[{"name":"Sample note.txt","data":"c2FtcGxl"}]
        })
    })
    .expect("fixed browser fixture");
    Page {
        url: Url::parse(url).expect("fixed browser label"),
        fixture,
        focus: None,
        selected: false,
        scroll: 0.,
    }
}

/// Render the same fixed page inventory for an explicitly selected fixture.
/// The request never supplies a filesystem path, connection or upstream URL.
pub(in crate::integrations) async fn notebook(
    mut socket: crate::integrations::channels::Socket,
    allowed: bool,
    room: bool,
) -> anyhow::Result<()> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let ack = if !room {
        json!({"ok":false,"error":"this computer is busy"})
    } else if allowed {
        json!({"ok":true})
    } else {
        json!({"ok":false,"error":"unknown fixture"})
    };
    socket.send(Message::text(ack.to_string())).await?;
    if !allowed || !room {
        socket.close(None).await?;
        return Ok(());
    }
    let mut head = Vec::new();
    while let Some(frame) = socket.next().await {
        let bytes = match frame? {
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Binary(bytes) => bytes,
            _ => break,
        };
        if bytes.is_empty() || head.len() + bytes.len() > 512 {
            break;
        }
        head.extend_from_slice(&bytes);
        if !head.windows(4).any(|p| p == b"\r\n\r\n") {
            continue;
        }
        let url = match head.as_slice() {
            b"GET / HTTP/1.1\r\nHost: browser.invalid\r\n\r\n" => Some(INDEX),
            b"GET /details HTTP/1.1\r\nHost: browser.invalid\r\n\r\n" => Some(DETAILS),
            _ => None,
        };
        let (status, body) = match url {
            Some(label) => {
                let fixture = page(label).fixture;
                let labels: Vec<_> = fixture
                    .elements
                    .iter()
                    .map(|node| node.label.as_str())
                    .collect();
                (
                    "200 OK",
                    format!("{}\n{}\n", fixture.title, labels.join("\n")),
                )
            }
            None => ("400 Bad Request", String::new()),
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.send(Message::binary(reply.into_bytes())).await?;
        break;
    }
    socket.close(None).await?;
    Ok(())
}

struct Window {
    profile: String,
    session: Session,
    expires: Instant,
}

impl Window {
    fn show(&mut self, url: &'static str) {
        // A managed window has one tab. Bound its back stack.
        if let Some(tab) = self.session.tabs.last_mut()
            && tab.history.len() == MAX_PAGES
        {
            tab.history.remove(0);
        }
        self.session.navigate(page(url), false);
    }

    fn event(&mut self, verb: &str, args: &Value) -> Value {
        if matches!(verb, "click" | "type" | "upload") && self.session.resolve(args).is_err() {
            return failure("stale_ref");
        }
        let mut next = None;
        let Ok(mut result) = self.session.apply(verb, args, &mut next) else {
            return failure(match verb {
                "back" => "no_history",
                "type" | "input_type" | "upload" => "no_field",
                "download" if self.session.pending => "browser_timeout",
                "download" => "no_download",
                _ => "bad_request",
            });
        };
        if let Some((destination, _)) = next {
            if destination.as_str() != DETAILS {
                return failure("not_on_site");
            }
            self.show(DETAILS);
        }
        let mut body = success();
        for field in ["text", "image", "file"] {
            if let Some(value) = result.get_mut(field) {
                body[field] = value.take();
            }
        }
        body
    }
}

pub(super) fn failure(code: &str) -> Value {
    let message = match code {
        "session_lost" => "Open a fixture page before sending events.",
        "browser_timeout" => "The command deadline has passed.",
        "not_on_site" => "Choose one of the permitted fixture pages.",
        "stale_ref" => "Read the page to refresh its references.",
        "no_history" => "There is no earlier page.",
        "no_field" => "Choose a compatible sample field.",
        "no_download" => "No sample file has downloaded.",
        "upload_failed" => "The sample file transfer failed.",
        _ => "The fixture cannot handle that request.",
    };
    json!({"ok":false,"error":code,"text":message,"signed_in":null})
}

fn success() -> Value {
    json!({"ok":true,"signed_in":null})
}

// Expiry and LRU order coincide because every touch resets the idle timer.
#[derive(Default)]
pub(super) struct Windows(VecDeque<Window>);

impl Windows {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn next_expiry(&self) -> Instant {
        self.0
            .front()
            .map_or_else(|| Instant::now() + IDLE, |w| w.expires)
    }

    pub(super) fn expire(&mut self) {
        let now = Instant::now();
        while self.0.front().is_some_and(|w| w.expires <= now) {
            self.0.pop_front();
        }
    }

    pub(super) fn execute(&mut self, cmd: &Command) -> Value {
        if cmd.profile.is_empty() {
            return failure("bad_request");
        }
        if Instant::now() >= cmd.deadline {
            return failure("browser_timeout");
        }
        if let Action::Refuse(code) = &cmd.action {
            return failure(code);
        }
        let window = self
            .0
            .iter()
            .position(|w| w.profile == cmd.profile)
            .and_then(|index| self.0.remove(index));
        let expires = Instant::now() + IDLE;
        let (mut body, mut window) = match &cmd.action {
            Action::Close => return success(),
            Action::Open(url, keep) => {
                let fresh = window.is_none();
                let mut window = window.unwrap_or_else(|| Window {
                    profile: cmd.profile.clone(),
                    session: Session::default(),
                    expires,
                });
                if fresh || !keep {
                    window.show(url);
                }
                (success(), window)
            }
            Action::Event(verb, args) => {
                let Some(mut window) = window else {
                    return failure("session_lost");
                };
                (window.event(verb, args), window)
            }
            Action::Refuse(_) => unreachable!(),
        };
        let page = window.session.page().expect("open fixture");
        body["url"] = json!(page.url.as_str());
        body["title"] = json!(page.fixture.title);
        window.expires = expires;
        if self.len() == CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back(window);
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pool: &mut Windows, profile: &str, verb: &str, args: Value) -> Value {
        let row = json!({"profile":profile,"verb":verb,"args":args,"sites":["browser.invalid"]});
        pool.expire();
        pool.execute(&Command::parse("test", &row, Instant::now()))
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_windows_refresh_expire_and_discard_old_state() {
        let mut pool = Windows::default();
        for n in 0..8 {
            let name = format!("p{n}");
            assert_eq!(
                run(&mut pool, &name, "open", json!({"url":INDEX}))["ok"],
                true
            );
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(run(&mut pool, "p0", "read", Value::Null)["ok"], true);
        for name in ["p8", "p9"] {
            run(&mut pool, name, "open", json!({"url":DETAILS}));
        }
        assert_eq!(pool.len(), 8);
        for name in ["p1", "p2"] {
            assert_eq!(
                run(&mut pool, name, "read", Value::Null)["error"],
                "session_lost"
            );
        }
        tokio::time::advance(Duration::from_secs(899)).await;
        pool.expire();
        assert_eq!(pool.len(), 3);
        run(&mut pool, "p9", "close", Value::Null);
        assert_eq!(pool.len(), 2);
        tokio::time::advance(Duration::from_secs(1)).await;
        pool.expire();
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn fixed_input_and_navigation_refresh_references() {
        let mut pool = Windows::default();
        let mut do_event = |verb, args| run(&mut pool, "p", verb, args);
        assert_eq!(do_event("open", json!({"url":INDEX}))["ok"], true);
        do_event("read", Value::Null);
        let typed = do_event("type", json!({"text":"demo","ref":"e1"}));
        assert_eq!(typed["ok"], true);
        do_event("input_key", json!({"key":"Ctrl+A"}));
        do_event("input_type", json!({"text":"sample"}));
        do_event("input_scroll", json!({"dy":650}));
        let next = do_event("input_click", json!({"x":10,"y":15}));
        assert_eq!(next["url"], DETAILS);
        let kept = do_event("open", json!({"url":INDEX,"keep":true}));
        assert_eq!(kept["title"], "Details");
        assert_eq!(do_event("back", Value::Null)["url"], INDEX);
        let stale = do_event("click", json!({"ref":"e1"}));
        assert_eq!(stale["error"], "stale_ref");
        let read = do_event("read", Value::Null);
        assert!(read["text"].as_str().unwrap().contains("sample"));
        assert_eq!(do_event("screenshot", Value::Null)["image"], "/9j/2Q==");
        assert_eq!(do_event("back", Value::Null)["error"], "no_history");
        for verb in ["copy", "fill", "evaluate", "upload", "input_type"] {
            assert_eq!(
                do_event(verb, json!({"text":"discard"}))["error"],
                "bad_request"
            );
        }
    }

    #[test]
    fn names_sites_and_fixed_page_checks() {
        assert!(valid("A9_-"));
        assert!(valid(&"x".repeat(64)));
        for name in ["", "../other", "a/b", ".p", "-p", "a b", &"x".repeat(65)] {
            assert!(!valid(name));
        }
        let mut pool = Windows::default();
        for (url, site) in [
            (INDEX, "other.invalid"),
            ("https://browser.invalid/?other", "browser.invalid"),
            ("http://127.0.0.1/", "browser.invalid"),
        ] {
            let row = json!({"profile":"p","verb":"open","args":{"url":url},"sites":[site]});
            let reply = pool.execute(&Command::parse("test", &row, Instant::now()));
            assert_eq!(reply["error"], "not_on_site");
            assert!(reply.get("url").is_none());
        }
        assert_eq!(pool.len(), 0);
    }

    #[tokio::test]
    async fn notebook_skips_ping_and_pong_before_http_request() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::{TcpListener, TcpStream};
        use tokio_tungstenite::{accept_async, client_async, tungstenite::Message};

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let ack = ws.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(ack.as_str(), r#"{"ok":true}"#);
            ws.send(Message::Ping(vec![1, 2].into())).await.unwrap();
            ws.send(Message::Pong(vec![3, 4].into())).await.unwrap();
            ws.send(Message::Binary(
                b"GET / HTTP/1.1\r\nHost: browser.invalid\r\n\r\n"
                    .to_vec()
                    .into(),
            ))
            .await
            .unwrap();
            // Tungstenite automatically answers the ping while reading.
            let pong = ws.next().await.unwrap().unwrap();
            assert_eq!(pong, Message::Pong(vec![1, 2].into()));
            let Message::Binary(reply) = ws.next().await.unwrap().unwrap() else {
                panic!("expected the binary HTTP response");
            };
            let text = String::from_utf8(reply.to_vec()).unwrap();
            assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
            assert!(text.contains("Notebook"), "{text}");
        });
        let stream = TcpStream::connect(addr).await.unwrap();
        let (socket, _) = client_async(format!("ws://{addr}/"), stream).await.unwrap();
        notebook(socket, true, true).await.unwrap();
        server.await.unwrap();
    }
}
