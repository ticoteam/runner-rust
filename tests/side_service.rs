use anyhow::Result;
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
};
use runner_rust::{
    hub::Hub,
    jobs::{SideJobs, SideState},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;

const NOW: &str = "2026-10-10T12:00:00Z";
const START: &str = "2026-10-10T09:00:00Z";

type Replies = Arc<Mutex<VecDeque<(String, u16, Value)>>>;
#[derive(Clone, Default)]
struct Script {
    replies: Replies,
    bodies: Arc<Mutex<Vec<Value>>>,
}

async fn handle(
    State(script): State<Script>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let path = uri.path().strip_prefix("/api/v2/").unwrap();
    let (want, status, answer) = script
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("extra request");
    let request = if method == Method::POST {
        serde_json::from_slice(&body).unwrap()
    } else {
        Value::Null
    };
    script
        .bodies
        .lock()
        .unwrap()
        .push(json!({"path":path,"body":request,"expected":want,"method":method.as_str()}));
    (StatusCode::from_u16(status).unwrap(), Json(answer))
}

impl Script {
    fn reply(&self, path: &str, status: u16, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .push_back((path.into(), status, body));
    }

    fn status(&self, source: &str) {
        self.reply(&format!("imports/sources/{source}/status"), 200, json!({}));
    }

    fn take(&self) -> Vec<Value> {
        assert!(self.replies.lock().unwrap().is_empty());
        let requests = std::mem::take(&mut *self.bodies.lock().unwrap());
        for request in &requests {
            assert_eq!(request["path"], request["expected"]);
            let get = matches!(
                request["path"].as_str(),
                Some("runners/importers" | "config")
            );
            assert_eq!(request["method"], if get { "GET" } else { "POST" });
        }
        requests.into_iter().map(|r| r["body"].clone()).collect()
    }
}

async fn fixture() -> Result<(Script, Hub)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", listener.local_addr()?))?;
    let script = Script::default();
    let app = Router::new().fallback(handle).with_state(script.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((script, hub))
}

#[tokio::test]
async fn assignment_relay_retry_and_revoke() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut jobs = SideJobs::new(dir.path())?;
    let (server, hub) = fixture().await?;
    let mut config = json!({"pushed":true,"side_now":NOW,"side_commands":{
        "google-meet":{"stdout":{"http_status":429,"detail":"ignored-provider-detail"}},
        "zoom":{"stdout":{"scopes":[]}}
    }});
    server.reply(
        "runners/importers",
        200,
        json!({"importers":[{"source":"obsolete"},{"source":"google-meet"},{"source":"zoom"}]}),
    );
    server.status("google-meet");
    server.reply("imports/sources/zoom/status", 503, json!({}));
    let pass = jobs.tick_hub(0, &config, &hub).await?;
    assert_eq!(
        pass["services"]["importers"]["sources"],
        json!(["google-meet", "zoom"])
    );
    let bodies = server.take();
    assert_eq!(bodies[1]["error_code"], "rate_limited");
    assert!(!bodies[1].to_string().contains("ignored-provider-detail"));
    assert_eq!(bodies[2], json!({"state":"ok","imported":0}));
    config["side_commands"]["google-meet"] = json!({"exit":1,"stdout":{}});
    assert_eq!(jobs.tick_hub(59, &config, &hub).await?["polled"], false);
    server.status("google-meet");
    jobs.tick_hub(60, &config, &hub).await?;
    assert_eq!(server.take()[0]["error_code"], "provider_error");
    jobs.hint();
    server.reply("runners/importers", 503, json!({}));
    assert_eq!(
        jobs.tick_hub(61, &config, &hub).await?["services"]["importers"]["running"],
        true
    );
    server.reply(
        "runners/importers",
        200,
        json!({"importers":[{"source":"google-meet"}]}),
    );
    jobs.tick_hub(179, &config, &hub).await?;
    assert_eq!(server.take().len(), 2);
    config["side_commands"]["google-meet"] = json!({"stdout":{"scopes":[{"id":"team","records":[{
        "started_at":START,"external_id":"meeting","owner_email":"guest@example.test",
        "transcript":[{"speaker":"Sam","text":"one","start_ms":-1,"end_ms":1000},
            {"speaker":"Sam","text":"two","start_ms":2000,"end_ms":3000}]}]}]}});
    server.reply("meetings/import", 200, json!({"changed":true}));
    server.status("google-meet");
    jobs.tick_hub(180, &config, &hub).await?;
    let bodies = server.take();
    assert_eq!(
        bodies[0]["transcript"],
        json!([{"speaker":"Sam","text":"one two","start_ms":0,"end_ms":3000}])
    );
    jobs.hint();
    server.reply("runners/importers", 403, json!({}));
    assert_eq!(
        jobs.tick_hub(181, &config, &hub).await?["services"]["importers"]["running"],
        false
    );
    server.take();
    jobs.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn accepted_revisions_survive_failure_and_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = SideState::open(dir.path())?;
    let mut jobs = SideJobs::new(dir.path())?;
    let (server, hub) = fixture().await?;
    let config = json!({"side_now":NOW,"side_commands":{
        "zoom":{"stdout":{"scopes":[{"id":"host","records":[
            {"external_id":"a","started_at":START,"revision":"r1","owner_email":"guest@example.test","transcript":"00:00 --> 00:01"},
            {"external_id":"b","started_at":START,"revision":"r2","owner_email":"host@example.test","transcript":"00:00 --> 00:02"},
            {"external_id":"c","started_at":"2026-10-10T10:00:00Z","pending":true}
        ]}]}},
        "granola":{"stdout":{"scopes":[{"id":"author","records":[
            {"external_id":"note","started_at":START,"owner_email":"guest@example.test","notes":"note","revision":"v1","private_notes":"discard-me"}
        ]}]}}
    }});
    let assigned = json!({"importers":[{"source":"zoom"},{"source":"granola"}]});
    server.reply("runners/importers", 200, assigned.clone());
    server.reply("meetings/import", 404, json!({"code":"not_found"}));
    server.reply("config", 200, json!({"owner_email":"OWNER@example.test"}));
    server.reply("meetings/import", 200, json!({"changed":true}));
    server.reply("meetings/import", 503, json!({"code":"outage"}));
    server.status("zoom");
    server.reply("meetings/import", 404, json!({"code":"not_found"}));
    server.status("granola");
    jobs.tick_hub(0, &config, &hub).await?;
    jobs.shutdown().await;
    let bodies = server.take();
    assert_eq!(bodies[1]["format"], "vtt");
    assert_eq!(bodies[3]["owner_email"], "owner@example.test");
    assert_eq!(bodies[5]["error_code"], "hub_rejected");
    assert_eq!(bodies[6]["private"], true);
    assert!(!bodies[6].to_string().contains("discard-me"));
    assert_eq!(bodies[7]["imported"], 0);
    let key = "meetings:zoom:host";
    assert_eq!(
        db.import_phase(key, "a", None, None)?.as_deref(),
        Some("r1")
    );
    assert_eq!(db.import_phase(key, "b", None, None)?, None);
    assert_eq!(
        db.import_cursor(key, None)?.as_deref(),
        Some("2026-10-08T12:00:00+00:00")
    );
    let mut jobs = SideJobs::new(dir.path())?;
    server.reply("runners/importers", 200, assigned);
    server.reply(
        "meetings/import",
        200,
        json!({"changed":true,"status":"deleted"}),
    );
    server.status("zoom");
    server.status("granola");
    jobs.tick_hub(0, &config, &hub).await?;
    jobs.shutdown().await;
    let bodies = server.take();
    assert_eq!(bodies[1]["external_id"], "b");
    assert_eq!(bodies[2]["imported"], 0);
    assert_eq!(
        db.import_cursor(key, None)?.as_deref(),
        Some("2026-10-10T10:00:00+00:00")
    );
    Ok(())
}

#[tokio::test]
async fn close_rechecks_late_revised_and_deleted_activities() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = SideState::open(dir.path())?;
    let mut jobs = SideJobs::new(dir.path())?;
    let (server, hub) = fixture().await?;
    let mut config = json!({"close":true,"side_now":NOW,"side_commands":{"close":{"stdout":{
        "call":[{"id":"late","status":"completed","date_created":START,"owner_email":"agent@example.test",
            "recording_url":"discard-me","lead_id":"lead_1"}],"meeting":[]
    }}}});
    server.reply("runners/importers", 403, json!({}));
    server.status("close");
    jobs.tick_hub(0, &config, &hub).await?;
    assert_eq!(
        server.take()[1],
        json!({"state":"ok","pending":1,"imported":0})
    );
    let speech = json!({"utterances":[{"speaker_label":"Guest","speaker_side":"contact",
        "start":1.2,"end":3.4,"text":"sample"}],"summary_text":"summary"});
    config["side_commands"]["close"]["stdout"]["call"][0]["recording_transcript"] = speech.clone();
    for (time, changed) in [(300, true), (600, false), (900, true)] {
        if time == 900 {
            config["side_commands"]["close"]["stdout"]["call"][0]["recording_transcript"]["utterances"]
                [0]["text"] = json!("revised");
        }
        server.reply("runners/importers", 403, json!({}));
        server.reply("imports/transcripts", 200, json!({"changed":changed}));
        server.status("close");
        jobs.tick_hub(time, &config, &hub).await?;
        let bodies = server.take();
        assert_eq!(bodies[1]["turns"][0]["start_ms"], 1200);
        assert_eq!(bodies[1]["duration_ms"], 3400);
        assert_eq!(
            bodies[1]["turns"][0]["text"],
            if time == 900 { "revised" } else { "sample" }
        );
        assert!(!bodies[1].to_string().contains("discard-me"));
        assert_eq!(
            bodies[2],
            json!({"state":"ok","pending":0,"imported":usize::from(changed)})
        );
    }
    assert_eq!(
        db.import_phase("close-transcripts:call", "late", None, None)?
            .as_deref(),
        Some("finished")
    );
    for (id, at) in [
        ("expired", "2026-08-01T00:00:00Z"),
        ("gone", START),
        ("retry", START),
        ("ready", "2026-10-10T10:00:00Z"),
        ("recent", "2026-10-10T11:58:00Z"),
    ] {
        db.check_close("meeting", id, at, None)?;
    }
    config["side_commands"]["close"]["stdout"] = json!({"call":[],"meeting":[],"details":{"meeting":{
        "gone":{"http_status":404},"retry":{"http_status":503},"recent":{"http_status":404},
        "ready":{"status":"completed","date_created":START,"transcripts":[{},speech.clone(),speech],
            "owner_email":"guest@example.test","attached_call_ids":["late","../invalid"]}
    }}});
    server.reply("runners/importers", 403, json!({}));
    server.reply("imports/transcripts", 404, json!({"code":"not_found"}));
    server.reply("config", 200, json!({"owner_email":"owner@example.test"}));
    server.reply("imports/transcripts", 200, json!({"changed":true}));
    server.reply("imports/transcripts", 200, json!({"changed":true}));
    server.status("close");
    jobs.tick_hub(1200, &config, &hub).await?;
    jobs.shutdown().await;
    let bodies = server.take();
    assert_eq!(bodies[1]["transcript_index"], 1);
    assert_eq!(bodies[1]["attached_call_ids"], json!(["late"]));
    assert_eq!(bodies[3]["owner_email"], "owner@example.test");
    assert_eq!(bodies[4]["transcript_index"], 2);
    assert_eq!(bodies[5], json!({"state":"ok","pending":2,"imported":1}));
    assert_eq!(
        db.pending_close("meeting", "retry")?.unwrap().last_checked,
        "2026-10-10T12:00:00+00:00"
    );
    assert!(db.pending_close("meeting", "recent")?.is_some());
    Ok(())
}
