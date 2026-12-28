use anyhow::Result;
use axum::{
    Json, Router,
    extract::{Path as Param, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use runner_rust::{
    hub::Hub,
    services::{
        SkillDelivery, add_skill_commands, bundle_sha, configure_skills, prepare_skills, skill_menu,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, time::timeout};

#[derive(Default)]
struct Data {
    skills: Vec<Value>,
    bundles: BTreeMap<String, Value>,
    requests: Vec<String>,
    receipts: Vec<(String, Value)>,
    refusal: Option<StatusCode>,
    hold: Option<Arc<Notify>>,
}

impl Data {
    fn offer(&mut self, name: &str, raw: Value) -> Result<String> {
        let sha = bundle_sha(&raw)?;
        self.bundles.insert(sha.clone(), raw);
        self.skills.push(json!({"name":name,"sha256":sha}));
        Ok(sha)
    }
}

type Shared = Arc<Mutex<Data>>;

async fn listing(State(data): State<Shared>) -> Result<Json<Value>, StatusCode> {
    let mut data = data.lock().unwrap();
    if let Some(status) = data.refusal.take() {
        return Err(status);
    }
    Ok(Json(json!({"skills":data.skills})))
}

async fn bundle(
    State(data): State<Shared>,
    Param(sha): Param<String>,
) -> Result<Json<Value>, StatusCode> {
    let mut data = data.lock().unwrap();
    data.requests.push(sha.clone());
    let files = data.bundles.get(&sha).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(json!({"files":files})))
}

async fn receipt(
    State(data): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> StatusCode {
    let key = headers["idempotency-key"].to_str().unwrap().to_owned();
    let hold = {
        let mut data = data.lock().unwrap();
        data.receipts.push((key, body));
        data.hold.clone()
    };
    if let Some(hold) = hold {
        hold.notified().await;
    }
    StatusCode::SERVICE_UNAVAILABLE
}

async fn server(data: Data) -> Result<(Hub, Shared)> {
    let state = Arc::new(Mutex::new(data));
    let app = Router::new()
        .route("/api/v2/attempts/{id}/skills", get(listing))
        .route("/api/v2/skills/bundles/{sha}", get(bundle))
        .route("/api/v2/attempts/{id}/skills/receipt", post(receipt))
        .with_state(state.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", socket.local_addr()?))?;
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    Ok((hub, state))
}

fn document(text: &str) -> Value {
    json!([
        {"path":"notes/guide.txt","content":"synthetic"},
        {"path":"SKILL.md","content":text}
    ])
}

#[test]
fn canonical_utf8_and_whole_bundle_limits() -> Result<()> {
    let raw = json!([
        {"path":"b.md","content":"é\n\"q\"\t\u{1}"},
        {"path":"SKILL.md","content":"x"}
    ]);
    let encoded =
        r#"[{"content":"x","path":"SKILL.md"},{"content":"é\n\"q\"\t\u0001","path":"b.md"}]"#;
    assert_eq!(
        bundle_sha(&raw)?,
        format!("{:x}", Sha256::digest(encoded.as_bytes()))
    );
    for path in [
        "", "/a", ".", "..", "a//b", "x/../y", "x\\y", "x\0y", "SKILL.md",
    ] {
        let files = json!([raw[1],{"path":path,"content":"text"}]);
        assert!(bundle_sha(&files).is_err());
    }
    assert!(bundle_sha(&document("bad\0text")).is_err());
    assert!(bundle_sha(&document(&"z".repeat(90001))).is_err());
    assert!(bundle_sha(&json!([{"path":"SKILL.md","content":"é".repeat(90000)}])).is_ok());
    assert!(bundle_sha(&json!([raw[1],{"path":"x".repeat(201),"content":""}])).is_err());
    assert!(bundle_sha(&json!([raw[0]])).is_err());
    let mut many = vec![raw[1].clone()];
    many.extend((0..100).map(|i| json!({"path":format!("{i}"),"content":""})));
    assert!(bundle_sha(&json!(many)).is_err());
    Ok(())
}

#[tokio::test]
async fn concurrent_requests_share_verified_bytes_and_repair_in_place() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut data = Data::default();
    let sha = data.offer("cards", document("first"))?;
    data.offer("summary", document("second"))?;
    data.offer("cards", document("ignored"))?;
    let (hub, state) = server(data).await?;
    let a = json!({"id":"one","bot":"demo"});
    let b = json!({"id":"two","bot":"demo"});
    let (left, right) = tokio::join!(
        prepare_skills(root, &hub, &a),
        prepare_skills(root, &hub, &b)
    );
    let dir = left?.unwrap();
    assert_eq!(Some(&dir), right?.as_ref());
    assert_eq!(state.lock().unwrap().requests.len(), 2);
    assert!(
        dir.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("demo-")
    );
    let cards = dir.join(".claude/skills/cards");
    let file = cards.join("SKILL.md");
    assert_eq!(fs::read_to_string(&file)?, "first");
    let index: Value = serde_json::from_slice(&fs::read(dir.join(".agents/skills.json"))?)?;
    assert_eq!(index, json!({"entries":[{"path":".claude/skills"}]}));
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    fs::File::open(&file)?.set_modified(old)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o644);
        assert_eq!(fs::metadata(&cards)?.permissions().mode() & 0o777, 0o755);
        fs::File::open(dir.parent().unwrap())?.set_modified(old)?;
    }
    state.lock().unwrap().skills.swap(0, 1);
    assert_eq!(prepare_skills(root, &hub, &a).await?.unwrap(), dir);
    assert_eq!(fs::metadata(&file)?.modified()?, old);
    #[cfg(unix)]
    assert_eq!(fs::metadata(dir.parent().unwrap())?.modified()?, old);

    fs::write(root.join(format!("skill-bundles/{sha}.json")), "[]")?;
    fs::write(&file, "edits")?;
    fs::create_dir(cards.join("stale"))?;
    assert_eq!(prepare_skills(root, &hub, &a).await?.unwrap(), dir);
    assert_eq!(state.lock().unwrap().requests.len(), 3);
    assert_eq!(fs::read_to_string(&file)?, "first");
    assert!(!cards.join("stale").exists());
    #[cfg(unix)]
    {
        let outside = root.join("untouched");
        fs::write(&outside, "sentinel")?;
        fs::remove_file(&file)?;
        std::os::unix::fs::symlink(&outside, &file)?;
        assert_eq!(prepare_skills(root, &hub, &a).await?.unwrap(), dir);
        assert_eq!(fs::read_to_string(&outside)?, "sentinel");
        assert_eq!(fs::read_to_string(&file)?, "first");
        assert!(!file.is_symlink());
    }

    let other = json!({"id":"two","bot":"../unusable"});
    let other_dir = prepare_skills(root, &hub, &other).await?.unwrap();
    assert_ne!(other_dir, dir);
    assert_eq!(other_dir.parent(), dir.parent());
    {
        let mut data = state.lock().unwrap();
        data.skills.clear();
        data.offer("cards", document("new version"))?;
    }
    #[cfg(unix)]
    fs::File::open(&other_dir)?.set_modified(old - Duration::from_secs(172800))?;
    let changed = prepare_skills(root, &hub, &a).await?.unwrap();
    assert_ne!(changed, dir);
    assert_eq!(fs::read_to_string(file)?, "first");
    #[cfg(unix)]
    assert!(!other_dir.exists());
    for entry in fs::read_dir(changed.parent().unwrap())? {
        assert!(!entry?.file_name().to_string_lossy().starts_with('.'));
    }
    let mut settings = json!({"add_dirs":["extra"]});
    configure_skills(&mut settings, &changed);
    configure_skills(&mut settings, &changed);
    assert_eq!(settings["company_skills"], json!(changed));
    assert_eq!(settings["add_dirs"], json!(["extra", changed]));
    assert_eq!(
        settings["skill_roots"],
        json!([changed.join(".claude/skills")])
    );
    Ok(())
}

#[tokio::test]
async fn failures_are_isolated_and_receipt_waits_for_its_own_attempt() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let hold = Arc::new(Notify::new());
    let mut data = Data {
        refusal: Some(StatusCode::BAD_GATEWAY),
        hold: Some(hold.clone()),
        ..Default::default()
    };
    let sha = data.offer("visible", document("---\ndescription: sample\n---"))?;
    data.offer("Uppercase", document("skip"))?;
    data.offer(
        "collision",
        json!([
            {"path":"SKILL.md","content":"text"},
            {"path":"SKILL.md/child","content":"never"}
        ]),
    )?;
    let bad = data.offer("invalid", document("before"))?;
    data.bundles.insert(bad, document("after"));
    data.skills
        .push(json!({"name":"absent","sha256":"0".repeat(64)}));
    let (hub, state) = server(data).await?;
    let attempt = json!({"id":"demo-1","bot":"demo"});
    let mut delivery = SkillDelivery::begin(root, &hub, &attempt);
    let staged = timeout(Duration::from_secs(5), delivery.stage())
        .await?
        .unwrap();
    assert_eq!(
        fs::read_dir(staged.directory().join(".claude/skills"))?.count(),
        1
    );
    let waiter = staged.landed();
    tokio::pin!(waiter);
    assert!(
        timeout(Duration::from_millis(20), &mut waiter)
            .await
            .is_err()
    );
    hold.notify_one();
    timeout(Duration::from_secs(5), waiter).await?;
    {
        let mut data = state.lock().unwrap();
        assert_eq!(data.requests.len(), 4);
        let expected = json!({"staged":[{"name":"visible","sha256":sha}]});
        let digest = format!("{:x}", Sha256::digest(expected.to_string()));
        let key = format!("skills-receipt:demo-1:{}", &digest[..16]);
        assert_eq!(data.receipts, [(key, expected)]);
        data.refusal = Some(StatusCode::NOT_FOUND);
    }
    assert!(prepare_skills(root, &hub, &attempt).await?.is_none());
    assert_eq!(skill_menu(root, "demo").len(), 1);
    state.lock().unwrap().skills.clear();
    assert!(prepare_skills(root, &hub, &attempt).await?.is_none());
    assert!(skill_menu(root, "demo").is_empty());
    assert_eq!(state.lock().unwrap().receipts.len(), 1);
    Ok(())
}

#[tokio::test]
async fn readiness_discovers_local_commands_before_company_skills() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut data = Data::default();
    data.offer(
        "brief",
        document("---\nname: Brief\ndescription: >\n  First\n  line\nargument-hint: [topic]\n---"),
    )?;
    data.offer("hide", document("---\nuser-invocable: false\n---"))?;
    data.offer("none", document("ordinary text"))?;
    data.offer("bad", document("---\nname: not.valid\n---"))?;
    data.offer("notes", document("---\ndescription: company\n---"))?;
    let (hub, _) = server(data).await?;
    let attempt = json!({"id":"menu","bot":"demo"});
    assert!(prepare_skills(root, &hub, &attempt).await?.is_some());
    let menu = skill_menu(root, "demo");
    assert_eq!(menu.len(), 2);
    assert_eq!(
        menu[0],
        json!({"name":"brief","help":"First line","args":"[topic]","kind":"harness"})
    );
    assert!(skill_menu(root, "other").is_empty());
    assert!(skill_menu(root, "../demo").is_empty());
    let dir = root.join("jobs/workspace/repos/demo__sample/.claude");
    fs::create_dir_all(dir.join("skills/notes"))?;
    fs::write(
        dir.join("skills/notes/SKILL.md"),
        "---\ndescription: local\n---",
    )?;
    fs::create_dir_all(dir.join("commands/ops"))?;
    fs::write(dir.join("commands/compact.md"), "duplicate")?;
    fs::write(
        dir.join("commands/ops/Review.md"),
        format!(
            "---\ndescription: {}\nargument-hint: {}\n---",
            "é".repeat(82),
            "x".repeat(105)
        ),
    )?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        dir.join("commands/compact.md"),
        dir.join("commands/link.md"),
    )?;
    let mut row =
        json!({"runtime":"claude","repository_present":true,"commands":[{"name":"compact"}]});
    add_skill_commands(root, "demo", "demo/sample", &mut row);
    add_skill_commands(root, "demo", "demo/sample", &mut row);
    let commands = row["commands"].as_array().unwrap();
    let names: Vec<_> = commands
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["compact", "notes", "review", "brief"]);
    assert_eq!(commands[1]["help"], "local");
    assert_eq!(commands[2]["help"], format!("{}…", "é".repeat(79)));
    assert_eq!(commands[2]["args"], "x".repeat(100));
    row["commands"] = json!([]);
    add_skill_commands(root, "demo", "demo/sample", &mut row);
    assert_eq!(row["commands"], json!([]));
    row["commands"] = json!(
        (0..29)
            .map(|n| json!({"name":n.to_string()}))
            .collect::<Vec<_>>()
    );
    add_skill_commands(root, "demo", "demo/sample", &mut row);
    assert_eq!(row["commands"].as_array().unwrap().len(), 30);
    Ok(())
}
