//! End-to-end browser verbs through the turn relay and the loopback hub.
use anyhow::Result;
use axum::{Json, Router, routing::post};
use runner_rust::hub::{Heartbeat, Hub};
use runner_rust::integrations::{Integrations, Lease};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

struct Relay {
    service: Integrations,
    lease: Lease,
    requests: Arc<Mutex<Vec<Value>>>,
    client: reqwest::Client,
    requested: Arc<Notify>,
    release: Arc<Notify>,
    _temp: tempfile::TempDir,
}

async fn fixture() -> Result<Relay> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let requested = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let started = requested.clone();
    let proceed = release.clone();
    let app = Router::new().route(
        "/api/v2/runners/me/browser-exit/tunnels",
        post(move |Json(request): Json<Value>| {
            let seen = seen.clone();
            let started = started.clone();
            let proceed = proceed.clone();
            async move {
                seen.lock().unwrap().push(request.clone());
                let page = match request["host"].as_str() {
                    Some("slow.invalid") => {
                        started.notify_one();
                        proceed.notified().await;
                        json!({"title":"Delayed","elements":[]})
                    }
                    Some("first.invalid") => json!({
                        "title":"Notebook","image":"/9j/2Q==",
                        "elements":[
                            {"role":"heading","level":1,"label":"Notes"},
                            {"role":"text","label":"Find"},
                            {"role":"textbox","label":"Find","required":true,"placeholder":"topic","rect":[1,1,50,20]},
                            {"role":"text","label":"Find"},
                            {"role":"textbox","label":"Locked","type":"Password","value":"discard-me","placeholder":"discard-me"},
                            {"role":"checkbox","label":"Pinned","rect":[20,630,20,20]},
                            {"role":"button","disabled":true,"label":"Clear"},
                            {"role":"textbox","hidden":true,"value":"discard-me"},
                            {"role":"link","label":"New","target":"_blank","href":"https://second.invalid/doc?q=discard-me#part"},
                            {"role":"link","label":"Bad","href":"http://127.0.0.1/"},
                            {"role":"frame","label":"sample.invalid"},
                            {"role":"select","options":["draft","published"]},
                        ]
                    }),
                    Some("second.invalid") => json!({
                        "title":"Document", "image":"/9j/2Q==",
                        "elements":[
                            {"role":"button","type":"file","label":"Import"},
                            {"role":"textbox","label":"Go","href":"https://empty.invalid/"}
                        ],
                        "downloads":[
                            {"name":"older","data":"YQ=="},
                            {"name":"../notes.txt","data":"aGk="},
                            {"name":"partial","pending":true,"data":""}
                        ]
                    }),
                    Some("long.invalid") => json!({"elements":[
                        {"role":"text","label":"🪴".repeat(8000)},
                        {"role":"button","label":"unreachable"}
                    ]}),
                    Some("empty.invalid") => json!({"elements":[]}),
                    _ => json!({"elements":"broken"}),
                };
                Json(json!({"page":page}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let temp = tempfile::tempdir()?;
    let service = Integrations::new(Hub::new(&url)?, temp.path())?;
    let lease = service
        .start_turn(
            "note",
            &json!({
                "synthetic_integrations":{"browser":true,"bot":"writer"}
            }),
        )
        .await?;
    Ok(Relay {
        service,
        lease,
        requests,
        requested,
        release,
        client: reqwest::Client::builder().no_proxy().build()?,
        _temp: temp,
    })
}

impl Relay {
    async fn send(&self, command: Value) -> Result<reqwest::Response> {
        let env = self.lease.environment();
        Ok(self
            .client
            .post(format!("{}/browser", env["SYNTHETIC_RELAY_URL"]))
            .bearer_auth(&env["SYNTHETIC_RELAY_TOKEN"])
            .json(&command)
            .send()
            .await?)
    }

    async fn ok(&self, command: Value) -> Result<Value> {
        let response = self.send(command).await?.error_for_status()?;
        let data = response.json::<Value>().await?;
        assert_eq!(data["ok"], true);
        Ok(data)
    }

    async fn reject(&self, command: Value) -> Result<()> {
        let response = self.send(command).await?;
        assert_eq!(response.status(), 502);
        assert_eq!(
            response.json::<Value>().await?,
            json!({"error":"unavailable"})
        );
        Ok(())
    }

    async fn open(&self) -> Result<()> {
        self.ok(json!({"verb":"open","url":"https://first.invalid/?q=discard-me"}))
            .await?;
        Ok(())
    }

    async fn read(&self) -> Result<Value> {
        self.ok(json!({"verb":"read"})).await
    }
}

#[tokio::test]
async fn outline_limits_visibility_and_reference_lifetimes() -> Result<()> {
    let relay = fixture().await?;
    relay.reject(json!({"verb":"read"})).await?;
    relay.open().await?;
    let page = relay.read().await?;
    let text = page["text"].as_str().unwrap();
    assert!(text.starts_with("Notebook — https://first.invalid/\n# Notes\n[e1] textbox \"Find\" (required) placeholder \"topic\""));
    assert_eq!(text.matches("Find").count(), 1);
    assert!(text.contains("[e5] link \"New\" -> https://second.invalid/doc\n"));
    assert!(text.contains("[frame] sample.invalid"));
    assert!(text.contains("options: \"draft\", \"published\""));
    assert!(!page.to_string().contains("discard-me"));
    assert!(page["elements"][1].get("value").is_none());
    for id in ["0", "e0", "e2", "e4", "e6", "button", "e99"] {
        relay.reject(json!({"verb":"click","ref":id})).await?;
    }
    relay.reject(json!({"verb":"screenshot"})).await?;
    relay
        .reject(json!({"verb":"type","ref":"e2","text":"hello"}))
        .await?;
    let old = &page["elements"][0]["ref"];
    relay
        .ok(json!({"verb":"type","ref":old,"text":"test"}))
        .await?;
    assert_eq!(relay.read().await?["elements"][0]["value"], "test");
    relay.reject(json!({"verb":"click","ref":old})).await?;
    relay
        .ok(json!({"verb":"open","url":"http://long.invalid"}))
        .await?;
    let long = relay.read().await?;
    let text = long["text"].as_str().unwrap();
    assert!(text.len() <= 30_000 && text.contains("the page goes on"));
    assert_eq!(long["elements"], json!([]));
    relay.reject(json!({"verb":"click","ref":"e1"})).await?;
    Ok(())
}

#[tokio::test]
async fn popup_adoption_history_tab_focus_and_reopen() -> Result<()> {
    let relay = fixture().await?;
    relay.open().await?;
    let first = relay.read().await?;
    relay
        .ok(json!({"verb":"open","url":"https://first.invalid/home","keep":true}))
        .await?;
    relay.ok(json!({"verb":"click","ref":" 5 "})).await?;
    assert_eq!(relay.requests.lock().unwrap().len(), 2);
    relay.reject(json!({"verb":"click","ref":"e1"})).await?;
    let tabs = relay.ok(json!({"verb":"tabs"})).await?;
    assert_eq!(tabs["active"], 2);
    assert_eq!(tabs["tabs"][1]["url"], "https://second.invalid/doc");
    relay.reject(json!({"verb":"back"})).await?;
    relay.read().await?;
    relay
        .ok(json!({"verb":"type","ref":"E2","text":"abc","submit":true}))
        .await?;
    assert!(
        relay.read().await?["text"]
            .as_str()
            .unwrap()
            .contains("nothing yet")
    );
    relay.ok(json!({"verb":"back"})).await?;
    assert_eq!(relay.read().await?["elements"][1]["value"], "abc");
    relay.ok(json!({"verb":"switch","tab":1})).await?;
    relay.reject(json!({"verb":"click","ref":"1"})).await?;
    assert_eq!(relay.read().await?["title"], "Notebook");
    relay.ok(json!({"verb":"close_tab"})).await?;
    assert_eq!(relay.read().await?["title"], "Document");
    relay.ok(json!({"verb":"close"})).await?;
    relay.reject(json!({"verb":"read"})).await?;
    relay.open().await?;
    relay.read().await?;
    relay
        .reject(json!({"verb":"click","ref":first["elements"][0]["ref"]}))
        .await?;
    Ok(())
}

#[tokio::test]
async fn focus_keys_scrolling_and_hit_testing() -> Result<()> {
    let relay = fixture().await?;
    relay.open().await?;
    relay.ok(json!({"verb":"input_click","x":10,"y":2})).await?;
    relay.ok(json!({"verb":"input_type","text":"old"})).await?;
    for key in [
        "Meta+a",
        "Shift+q",
        "+",
        "x",
        "Backspace",
        "Tab",
        "Space",
        "Shift+Tab",
    ] {
        relay.ok(json!({"verb":"input_key","key":key})).await?;
    }
    relay
        .reject(json!({"verb":"press","key":"Hyper+x"}))
        .await?;
    relay.reject(json!({"verb":"press","key":"Tabb"})).await?;
    relay.ok(json!({"verb":"press","key":"z"})).await?;
    let page = relay.read().await?;
    assert_eq!(page["elements"][0]["value"], "Q+z");
    assert_eq!(page["elements"][2]["checked"], true);
    relay.ok(json!({"verb":"input_scroll"})).await?;
    relay
        .ok(json!({"verb":"input_click","x":21,"y":31}))
        .await?;
    relay
        .reject(json!({"verb":"input_click","x":-1,"y":2}))
        .await?;
    assert_eq!(relay.read().await?["elements"][2]["checked"], false);
    assert_eq!(
        relay.ok(json!({"verb":"scroll","dy":40000})).await?["scroll"],
        20600.0
    );
    relay
        .reject(json!({"verb":"type","ref":"e1","text":"λ".repeat(50_001)}))
        .await?;
    relay
        .ok(json!({"verb":"type","ref":"e1","text":"λ".repeat(50_000)}))
        .await?;
    relay
        .ok(json!({"verb":"type","ref":"e1","text":""}))
        .await?;
    assert_eq!(relay.read().await?["elements"][0]["value"], "");
    Ok(())
}

#[tokio::test]
async fn synthetic_file_and_image_payloads_stay_in_memory() -> Result<()> {
    let relay = fixture().await?;
    relay.open().await?;
    relay.reject(json!({"verb":"download"})).await?;
    relay
        .ok(json!({"verb":"open","url":"http://second.invalid"}))
        .await?;
    relay.read().await?;
    relay
        .reject(json!({"verb":"upload","ref":"e1","data":"?"}))
        .await?;
    relay
        .reject(json!({"verb":"upload","ref":"e2","data":"YQ=="}))
        .await?;
    for (name, safe) in [
        ("..\\..\\.draft", "draft"),
        ("folder/notes.txt", "notes.txt"),
        ("..", "upload"),
    ] {
        let answer = relay
            .ok(json!({"verb":"upload","ref":"1","data":"YQ==","name":name}))
            .await?;
        assert_eq!(answer["name"], safe);
        assert_eq!(answer["size"], 1);
    }
    let page = relay.read().await?;
    assert_eq!(page["elements"][0]["value"], "upload");
    assert!(!page.to_string().contains("YQ=="));
    let result = relay.ok(json!({"verb":"download"})).await?;
    assert_eq!(result["file"], json!({"name":"notes.txt","data":"aGk="}));
    assert_eq!(
        relay.ok(json!({"verb":"screenshot"})).await?["image"],
        "/9j/2Q=="
    );
    Ok(())
}

#[tokio::test]
async fn grant_validation_revocation_and_failed_navigation() -> Result<()> {
    let relay = fixture().await?;
    for url in [
        "http://127.0.0.1",
        "file:///demo.invalid",
        "https://demo.invalid:80",
        "https://demo.invalid.other",
        "https://label@demo.invalid",
        "http://demo.invalid:5000",
    ] {
        relay.reject(json!({"verb":"open","url":url})).await?;
    }
    relay.service.heartbeat(&Heartbeat {
        browser_exit_bots: Some(vec!["other".to_owned()]),
        ..Default::default()
    });
    relay
        .reject(json!({"verb":"open","url":"https://first.invalid"}))
        .await?;
    assert!(relay.requests.lock().unwrap().is_empty());
    relay.service.heartbeat(&Heartbeat {
        browser_exit_bots: Some(vec!["writer".to_owned()]),
        ..Default::default()
    });
    relay.open().await?;
    assert_eq!(
        relay.requests.lock().unwrap()[0],
        json!({"bot":"writer","host":"first.invalid","port":443})
    );
    relay.read().await?;
    relay
        .reject(json!({"verb":"open","url":"https://broken.invalid"}))
        .await?;
    relay
        .ok(json!({"verb":"fill","ref":"1","value":"kept"}))
        .await?;
    assert_eq!(relay.read().await?["elements"][0]["value"], "kept");
    relay.service.heartbeat(&Heartbeat {
        browser_exit: Some(false),
        ..Default::default()
    });
    relay.reject(json!({"verb":"read"})).await?;
    relay
        .reject(json!({"verb":"open","url":"https://first.invalid"}))
        .await?;
    relay.ok(json!({"verb":"close"})).await?;
    assert_eq!(relay.requests.lock().unwrap().len(), 2);
    Ok(())
}

#[tokio::test]
async fn revoked_while_waiting_for_a_grant() -> Result<()> {
    let relay = fixture().await?;
    relay.open().await?;
    let navigate = relay.reject(json!({"verb":"open","url":"https://slow.invalid"}));
    let revoke = async {
        relay.requested.notified().await;
        relay.service.heartbeat(&Heartbeat {
            browser_exit: Some(false),
            ..Default::default()
        });
        relay.release.notify_one();
    };
    let (answer, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(navigate, revoke)
    })
    .await?;
    answer?;
    relay.service.heartbeat(&Heartbeat::default());
    assert_eq!(relay.read().await?["title"], "Notebook");
    Ok(())
}
