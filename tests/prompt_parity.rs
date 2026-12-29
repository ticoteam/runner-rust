use anyhow::Result;
use runner_rust::{
    continuity::{Plan, settle},
    services::{PromptState, prompt},
    state::Store,
};
use serde_json::{Value, json};

fn turn(id: &str) -> Value {
    json!({
        "id":id,"bot":"guide","conversation":{"id":"room","kind":"task"},
        "config":{"runtime":"pi","model":"synthetic","session":"task"},
        "message":{"id":id,"body":"Check this","from_actor":"human:sample"},
        "task":{"id":"a","title":"Synthetic task","checkpoint":"Checkpoint A"},
        "pipeline_notes":{"pipeline":"Pipeline alpha","stage":"Stage one"},
        "_repo_rules":"Synthetic repository instruction",
        "run_header":format!("Final card {id}")
    })
}

fn open(store: &Store, a: &Value) -> Result<Plan> {
    Plan::open(store, a, &mut a["config"].clone(), false)
}

fn commit(store: &Store, a: &Value, mut plan: Plan) -> Result<()> {
    plan.stage(Some("confirmed"), "completed", &Value::Null)?;
    settle(store, a["id"].as_str().unwrap(), true)
}

#[test]
fn accepted_context_shortens_only_unchanged_sections() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let first = turn("one");
    let mut plan = open(&store, &first)?;
    let text = plan.prompt(&first);
    assert!(text.contains("Checkpoint A") && text.contains("Pipeline alpha"));
    assert_eq!(
        plan.notes(),
        Some(json!({"pipeline":"given","stage":"given"}))
    );
    plan.context(2_000, false);
    commit(&store, &first, plan)?;

    let mut second = turn("two");
    second["task"]["updated_at"] = json!("now");
    second["task"]["checkpoint"] = json!("Checkpoint B");
    second["pipeline_notes"]["stage"] = json!("Stage two");
    let mut plan = open(&store, &second)?;
    let text = plan.prompt(&second);
    for hidden in [
        "Checkpoint B",
        "Pipeline alpha",
        "Stage one",
        "Synthetic repository instruction",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    assert!(text.contains("Assigned task a remains unchanged") && text.contains("Stage two"));
    assert!(text.contains("Tico-Run: two") && text.ends_with("Final card two"));
    assert_eq!(
        plan.notes(),
        Some(json!({"pipeline":"held","stage":"given"}))
    );
    let restore = plan.restore();
    assert!(
        restore.contains("Pipeline alpha") && restore.contains("Synthetic repository instruction")
    );
    assert!(!restore.contains("Stage two") && !restore.contains("Final card"));
    plan.context(2_500, false);
    commit(&store, &second, plan)?;

    let mut third = turn("three");
    third["config"]["task_model"] = json!({"model":"synthetic"});
    third["task"]["title"] = json!("Changed work");
    third["pipeline_notes"] = json!({"stage":" "});
    third["_repo_rules"] = json!("Changed rules");
    let mut plan = open(&store, &third)?;
    let text = plan.prompt(&third);
    assert!(text.contains("Checkpoint A") && text.contains("Changed work"));
    assert!(text.contains("Changed rules") && text.contains("stage notes are retired"));
    assert_eq!(
        plan.notes(),
        Some(json!({"pipeline":"retracted","stage":"retracted"}))
    );
    plan.context(2_700, false);
    commit(&store, &third, plan)?;
    third["id"] = json!("four");
    let plan = open(&store, &third)?;
    assert!(!plan.prompt(&third).contains("are retired"));
    assert_eq!(plan.notes(), None);

    let data = std::fs::read(dir.path().join("continuity.sqlite"))?;
    for secret in [
        "Pipeline alpha",
        "Changed rules",
        "Checkpoint A",
        "Changed work",
    ] {
        assert!(!data.windows(secret.len()).any(|s| s == secret.as_bytes()));
    }
    Ok(())
}

#[test]
fn restoring_after_compaction_updates_receipts_and_forces_a_full_next_turn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    for id in ["first", "second", "third"] {
        let mut a = turn(id);
        a["config"]["runtime"] = json!("claude");
        let mut plan = open(&store, &a)?;
        let text = plan.prompt(&a);
        if id == "second" {
            assert!(plan.restore().contains("Stage one"));
            assert_eq!(
                plan.notes(),
                Some(json!({"pipeline":"held","stage":"held"}))
            );
            plan.refreshed();
        } else {
            assert!(text.contains("Stage one") && plan.restore().is_empty());
        }
        assert_eq!(
            plan.notes(),
            Some(json!({"pipeline":"given","stage":"given"}))
        );
        plan.context(100, id == "second");
        commit(&store, &a, plan)?;
    }
    Ok(())
}

#[test]
fn uncertain_usage_or_compaction_keeps_full_prompts() -> Result<()> {
    for (runtime, used, compacted) in [
        ("pi", 0, false),
        ("pi", 150_000, false),
        ("pi", 50, true),
        ("claude", 149_999, false),
        ("codex", 100, false),
        ("antigravity", 100, false),
    ] {
        let dir = tempfile::tempdir()?;
        let store = Store(dir.path().to_owned());
        let mut first = turn("one");
        first["config"]["runtime"] = json!(runtime);
        let mut plan = open(&store, &first)?;
        plan.prompt(&first);
        if used > 0 {
            plan.context(used, compacted);
        }
        commit(&store, &first, plan)?;
        first["id"] = json!("two");
        let plan = open(&store, &first)?;
        let text = plan.prompt(&first);
        assert!(text.contains("Pipeline alpha"));
        let holds = matches!(runtime, "pi" | "claude") && !compacted;
        assert_eq!(text.contains("Synthetic repository instruction"), !holds);
        assert_eq!(
            plan.notes(),
            Some(json!({"pipeline":"given","stage":"given"}))
        );
    }
    Ok(())
}

#[test]
fn only_an_accepted_goal_revision_can_be_held() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut attempt = turn("lost");
    attempt["task"]["goal"] = json!({"goal_id":"g","objective":"Finish the draft"});
    attempt["chat_goal"] = json!({"id":"g","updated_at":"r1","status":"active"});
    let mut plan = open(&store, &attempt)?;
    assert!(plan.prompt(&attempt).contains("Waiting on:"));
    plan.stage(Some("confirmed"), "completed", &Value::Null)?;
    settle(&store, "lost", false)?;

    for (id, revision, pending) in [
        ("retry", "r1", true),
        ("same", "r1", false),
        ("new", "r2", true),
    ] {
        attempt["id"] = json!(id);
        attempt["chat_goal"]["updated_at"] = json!(revision);
        let plan = open(&store, &attempt)?;
        let text = plan.prompt(&attempt);
        assert_eq!(text.contains("Waiting on:"), pending);
        assert!(text.contains("Finish the draft") && text.ends_with("Final card lost"));
        commit(&store, &attempt, plan)?;
    }
    for control in [json!({"command":"brief"}), json!({"goal_action":"pause"})] {
        attempt["id"] = json!("control");
        attempt["message"]["refs"] = control;
        attempt["message"]["body"] = json!("/custom exact   ");
        let plan = open(&store, &attempt)?;
        assert_eq!(plan.prompt(&attempt), "/custom exact   ");
        assert_eq!(plan.notes(), None);
        settle(&store, "control", false)?;
    }
    Ok(())
}

#[test]
fn warm_history_carries_only_eligible_messages_since_the_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let first = turn("first");
    commit(&store, &first, open(&store, &first)?)?;
    let mut a = turn("current");
    a["history"] = json!([
        {"id":"past","body":"before cursor"},
        {"id":"first","body":"previous"},
        {"id":"batch","from_actor":"human:p","body":"collected","refs":{
            "live":{"kind":"batch"},"answer":"historical answer","attachments":["earlier file"]}},
        {"id":"same","from_actor":"bot:guide","body":"provider knows","same_session":true},
        {"id":"auto","from_actor":"bot:guide","body":"outside automation","refs":{"run":"x","automation":true}},
        {"id":"limited","body":"restricted","audience_limited":true},
        {"id":"current","body":"already here"},
        {"id":"later","body":"postdated"}
    ]);
    a["message"]["refs"] =
        json!({"answer":"current answer","attachments":["current file"],"comment":"related"});
    a["deferred"] = json!("Deferred summary");
    a["next_run"] = json!([{"title":"New assignment"}]);
    a["notes"] = json!(["FYI"]);
    let text = open(&store, &a)?.prompt(&a);
    for hidden in [
        "before cursor",
        "provider knows",
        "restricted",
        "already here",
        "postdated",
    ] {
        assert!(!text.contains(hidden));
    }
    let mut rest = text.as_str();
    for phrase in [
        "Conversation history",
        "human:p (batch responses)",
        "historical answer",
        "earlier file",
        "outside automation",
        "Pipeline alpha",
        "Stage one",
        "Current message",
        "current answer",
        "related",
        "current file",
        "Deferred summary",
        "New assignment",
        "FYI",
        "Final card current",
    ] {
        rest = rest
            .split_once(phrase)
            .unwrap_or_else(|| panic!("missing {phrase}"))
            .1;
    }
    Ok(())
}

#[test]
fn task_sources_and_personal_data_are_scoped() {
    let mut a = turn("page");
    a["bot"] = json!("assistant");
    a["conversation"] = json!({"scope":"personal","owner_actor":"human:sample","kind":"chat"});
    a["message"]["refs"] =
        json!({"assistant":true,"from_page":{"page":"goals","label":"Targets","body":"page body"}});
    a["learned"] =
        json!({"personal":["Shortlists"],"company":{"taught":"A rule"},"strategy":"Plan"});
    a["finance"] = json!({"lines":["Visible figure",{"raw":"outside brief"}],"detail":"ledger"});
    a["_proxied_tools"] =
        json!([{"name":"demo","env":"DEMO_KEY","url_env":"DEMO_URL","value":"hidden value"}]);
    let rows: Vec<_> = (0..11)
        .map(|n| {
            json!({"id":format!("source-{n}"), "version":2,
        "updated_at":"2026-01-01T12:00:00Z", "title":"Example\nline", "body":"document body"})
        })
        .collect();
    a["task_context"] =
        json!({"pages":rows, "meetings":[{"id":"session","transcript":"full transcript"}]});
    let text = prompt(&a);
    for shown in [
        "source-9 v2 2026-01-01 Example line",
        "Task meetings",
        "Targets",
        "Shortlists",
        "A rule",
        "Visible figure",
        "$DEMO_URL",
        "$DEMO_KEY",
    ] {
        assert!(text.contains(shown), "{shown}");
    }
    for hidden in [
        "source-10",
        "page body",
        "goals card",
        "outside brief",
        "ledger",
        "hidden value",
        "document body",
        "full transcript",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    a["message"]["from_actor"] = json!("bot:other");
    assert!(!prompt(&a).contains("Shortlists"));
    a["conversation"]["scope"] = json!("shared");
    a["message"]["from_actor"] = json!("human:sample");
    assert!(!prompt(&a).contains("A rule"));
}

const HELD: &str = "Standing instructions and data are unchanged";

fn chat(bot: &str, body: &str) -> Value {
    json!({
        "id":"run-1","bot":bot,"config":{"runtime":"claude"},
        "conversation":{"id":"desk","kind":"chat","scope":"personal","owner_actor":"human:mira"},
        "message":{"id":"m9","from_actor":"human:mira","body":body,"refs":{"assistant":true}}
    })
}

fn has(text: &str, phrases: &[&str]) {
    for phrase in phrases {
        assert!(text.contains(phrase), "missing {phrase} in {text}");
    }
}

fn lacks(text: &str, phrases: &[&str]) {
    for phrase in phrases {
        assert!(!text.contains(phrase), "unexpected {phrase} in {text}");
    }
}

#[test]
fn reply_style_is_standing_and_length_follows_each_message() {
    let style = "plain language for a busy person";
    let length = "opening sentence";
    let contract = "without adding backlog items";
    for bot in ["ledger-bot", "assistant"] {
        let mut a = chat(bot, "List every open invoice");
        let mut state = PromptState::default();
        has(
            &state.render(&a),
            &[style, contract, length, "complete list", "commit hashes"],
        );
        a["message"]["refs"]["voice"] = json!(true);
        let spoken = state.render(&a);
        has(&spoken, &[HELD, "one to three short sentences"]);
        lacks(&spoken, &[style, length]);
        has(
            &state.restore,
            &[style, "Spoken turns follow their own length rule"],
        );
    }

    let mut a = turn("handoff");
    has(&prompt(&a), &[style, length]);
    a["message"]["from_actor"] = json!("bot:tester");
    let handoff = prompt(&a);
    has(&handoff, &[style]);
    lacks(&handoff, &[length, contract]);

    // No person reads a bot's message in a chat without a task.
    let mut a = chat("ledger-bot", "Totals attached");
    a["message"]["from_actor"] = json!("bot:tester");
    lacks(&prompt(&a), &[style, length, contract]);
}

#[test]
fn only_the_owners_marked_words_give_the_named_assistant_private_scope() {
    let private = ["Assist human:mira privately", "Never approve a send"];
    let filing = "--from-message";
    let mut a = chat("assistant", "Plan my week");
    let text = prompt(&a);
    has(&text, &private);
    has(
        &text,
        &["rulebook", "--reply-to <comment>", "tico health check"],
    );
    lacks(&text, &[filing, "bot:designer"]);

    // Without a named owner, the claim's principal identifies the person.
    a["conversation"]["owner_actor"] = Value::Null;
    lacks(&prompt(&a), &private);
    a["principal"] = json!("human:mira");
    has(&prompt(&a), &private);

    for (field, value) in [
        ("from_actor", json!("bot:assistant")),
        ("from_actor", json!("human:guest")),
        ("refs", json!({"task":"t1"})),
    ] {
        let mut wake = chat("assistant", "Task finished");
        wake["message"][field] = value;
        lacks(&prompt(&wake), &private);
    }
    let mut shared = chat("assistant", "Plan our week");
    shared["conversation"]["scope"] = json!("shared");
    lacks(&prompt(&shared), &private);

    let other = prompt(&chat("ledger-bot", "Plan my week"));
    lacks(&other, &private);
    has(&other, &[filing, "bot:designer", "up to three tasks"]);

    // A server can rename its Assistant, company and product.
    let names =
        json!({"assistant_bot":" chief ","company_name":"Birch Works","app_name":"Workroom"});
    let mut renamed = chat("chief", "Plan my week");
    renamed["_names"] = names.clone();
    let text = prompt(&renamed);
    has(&text, &private);
    has(&text, &["teammate at Birch Works, in Workroom"]);
    let mut former = chat("assistant", "Plan my week");
    former["_names"] = names;
    lacks(&prompt(&former), &private);
    for blank in [json!("  "), json!(7), json!("two\nlines"), Value::Null] {
        let mut a = chat("assistant", "Plan my week");
        a["_names"] = json!({"assistant_bot":blank,"company_name":blank,"app_name":blank});
        let text = prompt(&a);
        has(&text, &private);
        has(&text, &["teammate at the company, in Tico"]);
    }
}

#[test]
fn personal_rooms_carry_posts_made_outside_the_session() {
    let mut a = chat("assistant", "What was that reminder?");
    a["after"] = json!("m1");
    a["history"] = json!([
        {"id":"m1","from_actor":"human:mira","body":"Watch my renewals"},
        {"id":"m2","from_actor":"bot:assistant","body":"Watching now","refs":{"run":{"attempt_id":"r0"}}},
        {"id":"m3","from_actor":"bot:assistant","body":"Domain expires Friday","refs":{"automation":"w1","by_run":"r8"}},
        {"id":"m4","from_actor":"bot:assistant","body":"Morning summary","refs":{"morning":"today","by_run":"r9"}},
        {"id":"m5","from_actor":"bot:assistant","body":"Relayed a reply","refs":{"quiet":true}},
        {"id":"m9","from_actor":"human:mira","body":"What was that reminder?"}
    ]);
    let text = prompt(&a);
    has(
        &text,
        &[
            "[m3]: Domain expires",
            "[m4]: Morning",
            "[m5]: Relayed a reply",
        ],
    );
    lacks(
        &text,
        &["Watch my renewals", "Watching now", "Earlier messages"],
    );

    // The server's explicit answer wins over run references.
    a["history"][1]["same_session"] = json!(false);
    a["history"][4]["same_session"] = json!(true);
    let text = prompt(&a);
    has(&text, &["Watching now"]);
    lacks(&text, &["Relayed a reply"]);

    a["history"][1]["same_session"] = json!(true);
    a["_replaced"] = json!(true);
    has(&prompt(&a), &["Watching now", "Relayed a reply"]);
}

#[test]
fn the_history_heading_names_a_lookup_only_when_messages_may_be_missing() {
    let lookup = "`tico conversation show desk`.\n\nCurrent message";
    let mut a = chat("ledger-bot", "And now?");
    lacks(&prompt(&a), &["Earlier messages are in"]);
    a["history"] = json!([
        {"id":"m1","from_actor":"human:mira","body":"Opening question"},
        {"id":"m9","from_actor":"human:mira","body":"And now?"}
    ]);
    let fresh = prompt(&a);
    has(&fresh, &["Earlier messages are in Tico", lookup]);
    lacks(&fresh, &["Opening question"]);
    for after in ["m1", "gone"] {
        a["after"] = json!(after);
        lacks(&prompt(&a), &["Earlier messages are in"]);
    }
    a["_side_ran"] = json!(true);
    has(&prompt(&a), &["Earlier messages are in Tico"]);
    a["conversation"]["id"] = json!("desk`; echo");
    has(&prompt(&a), &["`tico conversation show <conversation-id>`"]);
}

#[test]
fn learned_strategy_and_finance_facts_keep_their_audience() {
    let company = "tico assistant learn --company";
    let mut a = chat("assistant", "What matters today?");
    lacks(
        &prompt(&a),
        &["tico assistant learn", "private preferences"],
    );
    a["learned"] = json!({"personal":[]});
    has(&prompt(&a), &["tico assistant learn", "edit or delete"]);
    a["learned"] = json!({"personal":["Launches before hiring"]});
    let text = prompt(&a);
    has(&text, &["Launches before hiring", "Stop using any entry"]);
    lacks(&text, &[company, "tico goal list", "tico finance metric"]);

    a["learned"]["company"] = json!({"vision":"Calm tools","taught":["Autumn is quiet"]});
    a["learned"]["strategy"] = json!("Goal: renew twenty accounts");
    a["finance"] = json!({"lines":["Ads budget spent 25%"]});
    let mut state = PromptState::default();
    let text = state.render(&a);
    has(&text, &[company, "Calm tools", "Autumn is quiet"]);
    has(&text, &["tico rules list --mine", "renew twenty accounts"]);
    has(&text, &["tico finance metric", "Ads budget spent 25%"]);
    has(&state.render(&a), &[HELD]);
    a["finance"]["lines"] = json!(["Ads budget spent 40%"]);
    let edited = state.render(&a);
    has(&edited, &["Ads budget spent 40%"]);
    lacks(&edited, &[HELD, "spent 25%"]);

    // Strategy serves every bot. Personal and company layers do not.
    let mut task = turn("work");
    task["learned"] = a["learned"].clone();
    let text = prompt(&task);
    has(&text, &["renew twenty accounts"]);
    lacks(&text, &["Launches before hiring", "Calm tools", company]);
    task["learned"]["strategy"] = json!(" ");
    task["finance"] = json!({"lines":[]});
    lacks(&prompt(&task), &["tico goal list", "tico finance metric"]);
}

#[test]
fn update_and_playbook_facts_belong_to_one_turn() {
    let mut a = chat("assistant", "What is the top update?");
    let mut state = PromptState::default();
    lacks(&state.render(&a), &["updates page"]);
    a["updates"] = json!({"today":"2026-12-28","updates":[
        {"id":"u1","rank":1,"text":"Contract signed","link":"#/updates?day=2026-12-28&update=u1"}]});
    let asked = state.render(&a);
    has(
        &asked,
        &[
            HELD,
            "beside the updates page",
            "markdown link",
            "dated `today`",
            "latest earlier day",
            "outrank the default `rank`",
            "#/updates?day=2026-12-28&update=u1",
        ],
    );
    lacks(&state.restore, &["Contract signed", "updates page"]);
    a["updates"] = Value::Null;
    lacks(&state.render(&a), &["updates page", "Contract signed"]);

    let mut a = turn("scheduled");
    a["_stale_playbook"] = json!("The release playbook here is an older copy");
    lacks(&prompt(&a), &["older copy"]);
    a["routine"] = json!({"id":"weekly"});
    let mut state = PromptState::default();
    has(
        &state.render(&a),
        &["rather than a person's message", "older copy"],
    );
    let next = state.render(&a);
    has(&next, &[HELD, "older copy"]);
    lacks(&state.restore, &["older copy"]);
}

#[test]
fn delivery_and_approval_guidance_fits_the_room_and_role() {
    let text = prompt(&turn("deliver"));
    has(
        &text,
        &[
            "tico thread post room ",
            "tico task attach",
            "tico page publish <file>",
            "tico ok use <requirement> --for KIND:ID",
            "tico task comment <id>",
            "bot:video-owner",
        ],
    );
    lacks(&text, &["keeper"]);
    for bot in ["designer", "video-owner"] {
        let mut a = turn("draw");
        a["bot"] = json!(bot);
        let text = prompt(&a);
        has(&text, &["Include a visual"]);
        lacks(&text, &["File a task for bot:"]);
    }
    let mut a = turn("maintain");
    a["bot"] = json!("botops");
    has(&prompt(&a), &["`keeper`", "no human authority"]);
    a["task"] = Value::Null;
    lacks(&prompt(&a), &["`keeper`"]);

    let mut page = chat("ledger-bot", "Make a page");
    page["make_page"] = json!({"task":{"id":"t4"}});
    page["conversation"]["scope"] = json!("shared");
    let text = prompt(&page);
    has(&text, &["Include a visual", "Everyone in this shared room"]);
    has(&text, &["plain language", "reversible"]);
    lacks(&text, &["tico thread post", "tico task attach"]);
}

#[test]
fn onboarding_interviews_before_work_and_replaces_reply_rules() {
    let mut a = chat("ledger-bot", "Hello");
    let rules = [
        "Onboarding only",
        "onboarding/interview.md",
        "tico bot ready --summary",
    ];
    for state in ["needs_setup", "needs_onboarding"] {
        a["onboarding"] = json!(state);
        let text = prompt(&a);
        has(&text, &rules);
        lacks(
            &text,
            &["--from-message", "opening sentence", "tico health check"],
        );
    }
    a["onboarding"] = json!("ready");
    lacks(&prompt(&a), &rules);
    a["onboarding"] = json!("needs_setup");
    a["routine"] = json!({"id":"weekly"});
    lacks(&prompt(&a), &rules);
}

#[test]
fn cloud_machine_guidance_is_standing_and_local() -> Result<()> {
    let cloud = "dedicated Linux cloud machine";
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().to_owned());
    let mut a = turn("vm");
    lacks(&prompt(&a), &[cloud, "sudo"]);
    a["_host"] = json!({"cloud":false,"systemd":true});
    lacks(&prompt(&a), &[cloud, "sudo"]);

    a["_host"] = json!({"cloud":true,"systemd":true});
    let machine = [cloud, "passwordless", "systemd-run --user", "apt-get"];
    for id in ["vm", "again"] {
        a["id"] = json!(id);
        let mut plan = open(&store, &a)?;
        let text = plan.prompt(&a);
        if id == "vm" {
            has(&text, &machine);
        } else {
            has(&text, &[HELD]);
            lacks(&text, &machine);
            has(&plan.restore(), &machine);
        }
        plan.context(500, false);
        commit(&store, &a, plan)?;
    }

    // Moving a session to a sandbox replaces the advice it holds.
    a["id"] = json!("sandbox");
    a["_host"]["systemd"] = json!(false);
    let text = open(&store, &a)?.prompt(&a);
    has(&text, &[cloud, "When `sudo` is available"]);
    lacks(&text, &["passwordless", "systemd-run"]);

    let mut page = a.clone();
    page["make_page"] = json!({"task":{"id":"a"}});
    lacks(&prompt(&page), &[cloud]);

    // A claim cannot declare the runner's computer.
    for page in [false, true] {
        let mut claim = turn("claim");
        claim["_host"] = json!({"cloud":true,"systemd":true,"claimed":true});
        if page {
            claim["make_page"] = json!({"task":{"id":"a"}});
        }
        PromptState::checkout_instructions(dir.path(), None, &mut claim);
        assert!(claim["_host"].get("claimed").is_none());
    }
    Ok(())
}
