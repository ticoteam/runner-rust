//! A development child with no network access. It uses disposable markers
//! and records synthetic Claude message IDs. It never evaluates a prompt.
use anyhow::Result;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use uuid::Uuid;

/// Match the provider's transcript shape without writing prompt content.
fn transcribe(session: &str, frame: &Value) -> Result<()> {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Ok(());
    };
    if !home
        .parent()
        .is_some_and(|dir| dir.ends_with("runner-state/work"))
        || !home
            .file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|key| Uuid::parse_str(key).is_ok())
        || !frame["uuid"].is_string()
    {
        return Ok(());
    }
    anyhow::ensure!(home.canonicalize()? == home);
    let mut dir = home;
    for part in [".claude", "projects", "synthetic"] {
        dir = crate::isolation::directory(&dir, part)?;
    }
    let id = Uuid::parse_str(session)?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600);
    }
    let mut file = options.open(dir.join(format!("{id}.jsonl")))?;
    let meta = file.metadata()?;
    anyhow::ensure!(meta.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        anyhow::ensure!(meta.nlink() == 1);
    }
    writeln!(
        file,
        "{}",
        json!({"type":"user","uuid":frame["uuid"],"message":{"content":"Synthetic input"}})
    )?;
    Ok(())
}

pub fn child(runtime: &str, case: &str) -> Result<()> {
    if runtime == "background" && case == "wait-for-completion" {
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        anyhow::ensure!(input == "done\n");
        println!("Synthetic command completed after the turn");
        return Ok(());
    }
    let plan = runtime == "antigravity" && crate::accounts::antigravity::child_slot(case)?;
    if plan && case == "check" {
        return crate::accounts::antigravity::check_child();
    }
    if case == "sleep-without-stdout" {
        std::thread::sleep(std::time::Duration::from_secs(30));
        return Ok(());
    }
    let mut drain_observer = None;
    let mut thread = Uuid::new_v4().to_string();
    let mut claude_resume = false;
    if matches!(case, "claude-flags-old" | "claude-flags-new") {
        let args = std::env::args().skip(4).collect::<Vec<_>>();
        let new = case == "claude-flags-new";
        for (flag, value) in [
            ("--name", "Tico ops"),
            ("--thinking-display", "summarized"),
            ("--effort", "high"),
        ] {
            let seen = args
                .windows(2)
                .find(|pair| pair[0] == flag)
                .map(|pair| pair[1].as_str());
            anyhow::ensure!(
                seen == new.then_some(value),
                "unexpected Claude fixture flags"
            );
        }
    }
    if matches!(runtime, "claude" | "claude-code")
        && matches!(
            case,
            "plan-resume" | "drain-wait" | "claude-missing-session" | "claude-echo"
        )
    {
        // The adapter puts its own session last, after any parent fork ID.
        let args: Vec<_> = std::env::args().skip(4).collect();
        let target = args
            .windows(2)
            .rev()
            .find(|pair| matches!(pair[0].as_str(), "--session-id" | "--resume"))
            .ok_or_else(|| anyhow::anyhow!("missing Claude fixture session"))?;
        thread = Uuid::parse_str(&target[1])?.to_string();
        claude_resume = target[0] == "--resume";
    }
    let mut turn = String::new();
    let mut claude_round = 0;
    let mut claude_eaten = false;
    let mut pi_round = 0;
    let mut busy_round = 0;
    let mut resumed = false;
    let mut resume_calls = 0;
    let mut replacing_voice = false;
    let mut primed_voice = false;
    let mut compacted = false;
    let mut pause_first = matches!(case, "hang-first" | "late-interrupt");
    let mut parked_goal = None;
    let mut followup: Option<String> = None;
    let mut unread = None;
    let mut pending = Value::Null;
    let mut acp_model = Value::Null;
    let mut waiting_for_cancel = false;
    let mut approval_cancelled = false;
    let send = |value: Value| -> Result<()> {
        let mut output = std::io::stdout().lock();
        writeln!(output, "{value}")?;
        output.flush()?;
        Ok(())
    };
    let text = "Synthetic reply";
    for line in std::io::stdin().lock().lines() {
        let frame: Value = serde_json::from_str(&line?)?;
        let id = &frame["id"];
        let method = frame["method"]
            .as_str()
            .or_else(|| frame["type"].as_str())
            .unwrap_or("");
        let p = &frame["params"];
        let answer = |r: Value| json!({"jsonrpc":"2.0","id":id,"result":r});
        match (runtime, method) {
            ("antigravity", "authenticate") if plan => {
                anyhow::ensure!(p == &json!({"methodId":"oauth-personal"}));
                send(answer(json!({})))?;
            }
            ("antigravity" | "agy", "initialize") => send(answer(
                json!({"protocolVersion":1,"agentInfo":{"version":"1.5.0"},
                    "agentCapabilities":{"loadSession":true}}),
            ))?,
            ("codex", "initialize") if case.starts_with("release-") => send(answer(
                json!({"userAgent":format!("tico-keeper/{} (Linux)", &case["release-".len()..])}),
            ))?,
            (_, "initialize") => send(answer(
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}}),
            ))?,
            (_, "initialized") => (),
            ("codex", "thread/start" | "thread/resume" | "thread/fork")
                if case == "requirements-thread" =>
            {
                send(
                    json!({"id":id,"error":{"code":-32600,"message":"invalid value for `sandbox_mode`: `DangerFullAccess` is not in the allowed set [ReadOnly]"}}),
                )?;
            }
            ("codex", "thread/start" | "thread/resume" | "thread/fork")
                if case == "signed-out" =>
            {
                send(
                    json!({"id":id,"error":{"code":-32000,"message":"401 Unauthorized","codexErrorInfo":"unauthorized"}}),
                )?;
            }
            ("codex", "turn/start") if case == "requirements-turn" => {
                send(
                    json!({"id":id,"error":{"code":-32600,"message":"invalid thread settings override: invalid value for `approval_policy`: `Granular(Synthetic { rules: false })` is not in the allowed set [Never]"}}),
                )?;
            }
            ("codex", "thread/start" | "thread/resume" | "thread/fork") => {
                if method == "thread/resume" {
                    resume_calls += 1;
                    let refusal = match case {
                        "resume-once" if resume_calls == 1 => Some("app server busy"),
                        "resume-busy" => Some("app server busy"),
                        "resume-absent" | "replacement-crash" => {
                            Some("no rollout found for thread id")
                        }
                        _ => None,
                    };
                    if let Some(message) = refusal {
                        send(json!({"id":id,"error":{"code":-32603,"message":message}}))?;
                        continue;
                    }
                }
                if method == "thread/resume" && matches!(case, "busy-missing" | "voice-missing") {
                    replacing_voice = case == "voice-missing";
                    send(json!({"id":id,"error":{"code":-32000,"message":"thread not found"}}))?;
                    continue;
                }
                resumed = method == "thread/resume";
                if case == "close-before-thread" {
                    return Ok(());
                }
                if case == "oversized-thread" {
                    thread = "z".repeat(201);
                }
                if method == "thread/fork" {
                    thread = Uuid::new_v4().to_string();
                } else if let Some(old) = p["threadId"].as_str() {
                    thread = old.into();
                }
                send(answer(json!({"thread":{"id":thread}})))?;
                send(json!({"method":"thread/started","params":{"thread":{"id":thread}}}))?;
            }
            ("codex", "thread/compact/start") => {
                anyhow::ensure!(p["threadId"] == thread);
                send(answer(json!({})))?;
                if matches!(case, "compact-saved" | "compact-ended-failed") {
                    anyhow::ensure!(resumed && !compacted);
                    compacted = true;
                    let wrong =
                        json!({"method":"thread/compacted","params":{"threadId":"another"}});
                    send(wrong)?;
                    let mut ended = json!({"id":"maintenance","status":"completed"});
                    if case == "compact-ended-failed" {
                        ended["status"] = json!("failed");
                        ended["error"] = json!({"message":"context too large"});
                    }
                    send(
                        json!({"method":"turn/completed","params":{"threadId":thread,"turn":ended}}),
                    )?;
                } else {
                    send(json!({"method":"thread/compacted","params":{"threadId":thread}}))?;
                }
            }
            ("codex", "thread/goal/set") => {
                if case == "goal-park" {
                    anyhow::ensure!(
                        parked_goal == Some(false)
                            && p["threadId"] == thread
                            && p["status"] == "paused"
                    );
                    parked_goal = Some(true);
                }
                if case == "goal-refused" {
                    send(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
                    )?;
                    continue;
                }
                let goal = json!({"objective":p["objective"],"status":p["status"]});
                send(
                    json!({"method":"thread/goal/updated","params":{"threadId":thread,"goal":goal}}),
                )?;
                send(answer(json!({"goal":goal})))?;
            }
            ("codex", "thread/goal/clear") => {
                send(json!({"method":"thread/goal/cleared","params":{"threadId":thread}}))?;
                send(answer(json!({})))?;
            }
            ("codex", "thread/backgroundTerminals/list") if case.starts_with("codex-settle") => {
                anyhow::ensure!(p["threadId"] == thread);
                match case {
                    "codex-settle-live" => send(answer(json!({"data":[{"processId":"live"}]})))?,
                    "codex-settle-refused" => send(json!({"jsonrpc":"2.0","id":id,
                        "error":{"code":-32601,"message":"listing unavailable"}}))?,
                    "codex-settle-pages" if p["cursor"].is_null() => {
                        send(answer(json!({"data":[],"nextCursor":"more"})))?;
                    }
                    "codex-settle-pages" => {
                        anyhow::ensure!(p["cursor"] == "more");
                        send(answer(json!({"data":[]})))?;
                    }
                    _ => {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        send(answer(json!({"data":[]})))?;
                    }
                }
            }
            ("codex", "turn/start" | "review/start") => {
                anyhow::ensure!(parked_goal.is_none(), "prompt before goal interruption");
                if case == "compact-ended-failed" && compacted {
                    anyhow::bail!("prompt on the failed maintenance process");
                }
                if matches!(case, "release-0.170.0" | "release-0.171.0") {
                    let body = p["input"][0]["text"].as_str().unwrap_or_default();
                    let context = p["additionalContext"].to_string();
                    let retained = case == "release-0.171.0";
                    anyhow::ensure!(context.contains("an AI teammate at") == retained);
                    anyhow::ensure!(body.contains("an AI teammate at") != retained);
                    anyhow::ensure!(
                        body.contains("Editable station plan")
                            && !context.contains("Editable station plan")
                    );
                    anyhow::ensure!(body.ends_with("reply"));
                }
                if case == "codex-effort" {
                    let prompt = p["input"][0]["text"].as_str().unwrap_or_default();
                    let expected = if prompt.ends_with("Expect xhigh") {
                        "xhigh"
                    } else {
                        anyhow::ensure!(prompt.ends_with("Expect high"));
                        "high"
                    };
                    anyhow::ensure!(p["effort"] == expected, "unexpected reasoning effort");
                }
                if case == "named-assistant" {
                    let prompt = p["input"][0]["text"].as_str().unwrap_or_default();
                    anyhow::ensure!(
                        prompt.contains("Assist human:test privately")
                            && prompt.contains("teammate at Birch Works, in Workroom")
                    );
                }
                if resume_calls > 0
                    && matches!(
                        case,
                        "resume-absent" | "resume-busy" | "resume-once" | "replacement-crash"
                    )
                {
                    let prompt = p["input"][0]["text"].as_str().unwrap_or_default();
                    anyhow::ensure!(prompt.contains("next question"));
                    anyhow::ensure!(prompt.contains("New session.") != resumed);
                    if !resumed {
                        anyhow::ensure!(prompt.contains("checkpoint for synthetic task"));
                    }
                    if case == "replacement-crash" {
                        return Ok(());
                    }
                }
                if matches!(case, "voice-recovery" | "voice-missing") {
                    let prompt = p["input"][0]["text"].as_str().unwrap_or_default();
                    if prompt.ends_with("Cold failure") || prompt.ends_with("Lose child") {
                        return Ok(());
                    }
                    if resumed {
                        anyhow::ensure!(
                            prompt
                                == "Updated call notes (context only):\nagenda\n\nParticipant utterance:\nContinue"
                        );
                    } else if !primed_voice {
                        let expected = if replacing_voice {
                            "Fresh primer"
                        } else {
                            "Private header\n\nWarm up"
                        };
                        anyhow::ensure!(
                            prompt
                                == format!(
                                    "For call replies, answer in one or two short spoken sentences.\n{expected}"
                                )
                        );
                        primed_voice = true;
                    } else {
                        anyhow::ensure!(prompt == "Participant utterance:\nContinue");
                    }
                }
                let settle = case.starts_with("codex-settle") && turn.is_empty();
                turn = Uuid::new_v4().to_string();
                send(answer(json!({"turn":{"id":turn}})))?;
                send(
                    json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}}),
                )?;
                if settle {
                    send(
                        json!({"method":"item/started","params":{"threadId":thread,"turnId":turn,
                        "item":{"type":"commandExecution","id":"shell-item","command":"ls","processId":"live"}}}),
                    )?;
                }
                if case == "interrupted-fragments" {
                    let mut batch = Vec::new();
                    for word in ["first", "second"] {
                        writeln!(
                            batch,
                            "{}",
                            json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"turnId":turn,"itemId":"a","delta":word}})
                        )?;
                    }
                    writeln!(
                        batch,
                        "{}",
                        json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"interrupted"}}})
                    )?;
                    std::io::stdout().lock().write_all(&batch)?;
                    continue;
                }
                if matches!(case, "retry-child" | "retry-refused") {
                    let (target, key) = if case == "retry-child" {
                        send(json!({"method":"thread/started","params":{"thread":{
                            "id":"child","parentThreadId":thread}}}))?;
                        send(json!({"method":"turn/started","params":{"threadId":"child",
                            "turn":{"id":"work"}}}))?;
                        ("child", "work")
                    } else {
                        (thread.as_str(), turn.as_str())
                    };
                    send(
                        json!({"method":"error","params":{"threadId":target,"turnId":key,
                        "willRetry":true,"error":{"message":"Reconnecting","codexErrorInfo":"other",
                        "additionalDetails":"workspace routing discovery unauthorized (401)"}}}),
                    )?;
                    continue;
                }
                if case.starts_with("busy-") {
                    anyhow::ensure!(p["threadId"] == thread, "busy retry changed threads");
                    let input = p["input"].as_array().expect("turn input");
                    anyhow::ensure!(
                        input.is_empty() == (busy_round > 0),
                        "busy retry duplicated input"
                    );
                    busy_round += 1;
                    let overloaded = match case {
                        "busy-once" => busy_round == 1,
                        "busy-twice" => busy_round <= 2,
                        _ => true,
                    };
                    if !resumed && overloaded {
                        if busy_round == 1 && case != "busy-before" {
                            send(
                                json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,
                                "item":{"id":"fixture-action","type":"commandExecution","command":"echo synthetic","exitCode":0}}}),
                            )?;
                        }
                        send(
                            json!({"method":"turn/completed","params":{"threadId":thread,
                            "turn":{"id":turn,"status":"failed","error":{"message":"Selected model is at capacity.","codexErrorInfo":"serverOverloaded"}}}}),
                        )?;
                        continue;
                    }
                }
                if case == "buffered-finish" {
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"turnId":turn,"itemId":"a","delta":"Buffered "}}),
                    )?;
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while !std::path::Path::new(".finish-synthetic-turn").is_file() {
                        anyhow::ensure!(std::time::Instant::now() < until, "fixture marker absent");
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                if case == "slow-input" {
                    std::thread::sleep(std::time::Duration::from_millis(1800));
                }
                if case == "voice"
                    && p["input"][0]["text"]
                        .as_str()
                        .is_some_and(|s| s.trim_end().ends_with("Stall"))
                {
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"turnId":turn,"itemId":"a","delta":"Waiting"}}),
                    )?;
                    continue;
                }
                if matches!(case, "refuse-hold" | "refuse-late") {
                    anyhow::ensure!(followup.is_none(), "turn started after a lost lease");
                    continue;
                }
                // A stopped process that never ended must be replaced.
                // Only a new process resuming its thread can answer again.
                if matches!(case, "hang" | "hang-interrupt" | "cut-late" | "cut-unread")
                    || (case == "hang-until-resume" && !resumed)
                    || std::mem::take(&mut pause_first)
                {
                    continue;
                }
                if case == "batch-refuse" {
                    let Some(_) = followup.take() else {
                        continue;
                    };
                    let body = p["input"][0]["text"].as_str().unwrap_or_default();
                    let second = "human:first: revise June";
                    let last = "human:second: add July";
                    anyhow::ensure!(
                        !body.contains("already read")
                            && !body.contains("duplicate")
                            && body.matches(second).count() == 1
                            && body.matches(last).count() == 1
                            && body.find(second) < body.find(last),
                        "wrong carried batch"
                    );
                }
                if matches!(case, "steer" | "unread" | "carry" | "refuse") {
                    let Some(expected) = followup.take() else {
                        continue;
                    };
                    anyhow::ensure!(
                        p["input"][0]["text"]
                            .as_str()
                            .is_some_and(|s| s.contains(&expected)),
                        "missing carried input"
                    );
                }
                #[cfg(target_os = "linux")]
                if matches!(case, "orphan-crash" | "orphan-close") {
                    // This fixture deliberately leaves a descendant holding the
                    // pipes and a file lock. Only the test runner owns the group.
                    let cwd = std::env::current_dir()?;
                    anyhow::ensure!(
                        cwd.parent()
                            .is_some_and(|dir| dir.ends_with("runner-state/work"))
                            && cwd
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| Uuid::parse_str(s).is_ok())
                    );
                    let (lock, _) = tempfile::Builder::new()
                        .prefix("writer-")
                        .tempfile_in(&cwd)?
                        .keep()?;
                    lock.try_lock()?;
                    let mut child = std::process::Command::new(std::env::current_exe()?)
                        .args(["__synthetic", "codex", "sleep-without-stdout"])
                        .env_clear()
                        .stdin(lock)
                        .spawn()?;
                    std::thread::spawn(move || child.wait());
                    if case == "orphan-crash" {
                        std::process::exit(8);
                    }
                }
                if case == "stderr-crash" {
                    let mut err = std::io::stderr().lock();
                    err.write_all(&vec![b'x'; 256 * 1024])?;
                    err.write_all(b"\nprivate-fixture-data\nSynthetic provider fault")?;
                    err.flush()?;
                    std::process::exit(9);
                }
                #[cfg(unix)]
                if case == "closed-stdout" {
                    // Replace only this fixture process. Its pid remains live
                    // after the new null stdout releases the original pipe.
                    use std::os::unix::process::CommandExt;
                    return Err(std::process::Command::new(std::env::current_exe()?)
                        .args(["__synthetic", "codex", "sleep-without-stdout"])
                        .env_clear()
                        .stdout(std::process::Stdio::null())
                        .exec()
                        .into());
                }
                if case == "crash"
                    || (case == "reaper-sequence"
                        && p["input"][0]["text"]
                            .as_str()
                            .is_some_and(|prompt| prompt.ends_with("Exit before replying")))
                {
                    std::process::exit(7);
                }
                if case == "usage" {
                    for n in [1, 2, 2] {
                        let tokens = json!({"inputTokens":n*40,"cachedInputTokens":n*8,"outputTokens":n*5,"totalTokens":n*45});
                        send(
                            json!({"method":"thread/tokenUsage/updated","params":{"threadId":thread,"turnId":turn,"tokenUsage":{"total":tokens,"last":tokens}}}),
                        )?;
                    }
                }
                if case == "limits-then-ok" {
                    send(
                        json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
                            "limitId":"codex","primary":{"usedPercent":17,"windowDurationMins":300}
                        }}}),
                    )?;
                }
                if matches!(case, "tool-then-limit" | "text-then-limit") {
                    let item = if case == "tool-then-limit" {
                        json!({"id":"act","type":"commandExecution","command":"echo synthetic","exitCode":0})
                    } else {
                        json!({"id":"notice","type":"agentMessage","text":"Synthetic notice"})
                    };
                    send(
                        json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,"item":item}}),
                    )?;
                }
                if matches!(case, "limit" | "tool-then-limit" | "text-then-limit") {
                    send(
                        json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"failed","error":{"message":"Usage limit reached","codexErrorInfo":"usageLimitExceeded"}}}}),
                    )?;
                    continue;
                }
                if case == "codex-failed-tool" {
                    for (key, command, status, exit, output) in [
                        ("good", "ls", "completed", 0, "All quiet"),
                        (
                            "bad",
                            "DEMO_TOKEN=paper-label cargo test",
                            "failed",
                            2,
                            "Bearer paper-label\nOne case failed",
                        ),
                    ] {
                        let mut item = json!({"type":"commandExecution","id":key,"command":command,"status":"inProgress"});
                        send(
                            json!({"method":"item/started","params":{"threadId":thread,"turnId":turn,"item":item}}),
                        )?;
                        item["status"] = json!(status);
                        item["exitCode"] = json!(exit);
                        item["aggregatedOutput"] = json!(output);
                        send(
                            json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,"item":item}}),
                        )?;
                    }
                }
                // Report only fixed fixture labels. Never return a host path.
                let text = if case == "checkout" {
                    let dir = std::env::current_dir()?;
                    if dir.ends_with("workspace/repos/acme__demo") {
                        "base"
                    } else if dir.ends_with("workspace/tasks/issue") {
                        "task"
                    } else if dir.ends_with("workspace")
                        && dir
                            .parent()
                            .is_some_and(|p| p.join(".fixture-lease").is_file())
                    {
                        for var in ["HUB_WORKSPACE", "TICO_PROJECTS_DIR"] {
                            anyhow::ensure!(
                                std::env::var_os(var).as_deref() == Some(dir.as_os_str())
                            );
                        }
                        if dir.join(".git").is_dir() {
                            "copy"
                        } else if dir.join(".tico-make-page-attempt").is_file() {
                            "page"
                        } else {
                            "scratch"
                        }
                    } else {
                        "absent"
                    }
                } else {
                    text
                };
                let words = if case == "checkout" {
                    std::slice::from_ref(&text)
                } else {
                    &["Synthetic ", "reply"]
                };
                for word in words {
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"turnId":turn,"itemId":"a","delta":word}}),
                    )?;
                }
                send(
                    json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,"item":{"id":"a","type":"agentMessage","phase":"final_answer","text":text}}}),
                )?;
                send(
                    json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}}),
                )?;
                if case == "goal-park"
                    && p["input"][0]["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("Draft the report"))
                {
                    parked_goal = Some(false);
                    turn = Uuid::new_v4().to_string();
                    send(
                        json!({"method":"thread/goal/updated","params":{"threadId":thread,"goal":{"status":"active"}}}),
                    )?;
                    send(
                        json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}}),
                    )?;
                }
                if case == "exit-after-answer" {
                    return Ok(());
                }
                if matches!(case, "goal-continue" | "goal-drain") {
                    turn = Uuid::new_v4().to_string();
                    let continuation = "Synthetic continuation";
                    send(
                        json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}}),
                    )?;
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"turnId":turn,"itemId":"second","delta":continuation}}),
                    )?;
                    send(
                        json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,"item":{"id":"second","type":"agentMessage","phase":"final_answer","text":continuation}}}),
                    )?;
                    if case == "goal-drain"
                        && !p["input"][0]["text"]
                            .as_str()
                            .is_some_and(|text| text.contains("Finish the draft"))
                    {
                        // Hold this autonomous turn for a supervisor interrupt.
                        continue;
                    }
                    send(
                        json!({"method":"thread/goal/updated","params":{"threadId":thread,"goal":{"status":"complete","objective":"Complete the report"}}}),
                    )?;
                    send(
                        json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":"completed"}}}),
                    )?;
                }
                if case == "background" {
                    send(
                        json!({"method":"item/started","params":{"threadId":thread,"turnId":turn,"item":{"type":"commandExecution","id":"bg-task","command":"synthetic"}}}),
                    )?;
                }
            }
            ("codex", "turn/interrupt" | "turn/steer") => {
                if case == "goal-park" {
                    anyhow::ensure!(
                        parked_goal.take() == Some(true)
                            && method == "turn/interrupt"
                            && p["threadId"] == thread
                            && p["turnId"] == turn
                    );
                }
                if matches!(case, "refuse-hold" | "refuse-late") {
                    anyhow::ensure!(method == "turn/steer" && p["clientUserMessageId"] == "m-1");
                    anyhow::ensure!(followup.replace(String::new()).is_none(), "second steer");
                    let refusal = json!({"jsonrpc":"2.0","id":id,
        "error":{"message":"turn already ended"}});
                    if case == "refuse-hold" {
                        send(refusal.clone())?;
                    }
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":thread,
        "turnId":turn,"itemId":"a","delta":"Holding "}}),
                    )?;
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while !std::path::Path::new(".finish-synthetic-turn").is_file() {
                        anyhow::ensure!(std::time::Instant::now() < until, "fixture marker absent");
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    if case == "refuse-late" {
                        send(refusal)?;
                    }
                    send(
                        json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,
        "item":{"id":"a","type":"agentMessage","phase":"final_answer","text":text}}}),
                    )?;
                    send(
                        json!({"method":"turn/completed","params":{"threadId":thread,
        "turn":{"id":turn,"status":"completed"}}}),
                    )?;
                    continue;
                }
                if case == "retry-child" {
                    anyhow::ensure!(method == "turn/interrupt");
                    anyhow::ensure!(p["threadId"] == "child" && p["turnId"] == "work");
                    send(answer(json!({})))?;
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"child",
                        "turn":{"id":"work","status":"interrupted"}}}),
                    )?;
                    send(
                        json!({"method":"item/completed","params":{"threadId":thread,
                        "turnId":turn,"item":{"id":"a","type":"agentMessage",
                        "phase":"final_answer","text":"Parent continued"}}}),
                    )?;
                    send(
                        json!({"method":"turn/completed","params":{"threadId":thread,
                        "turn":{"id":turn,"status":"completed"}}}),
                    )?;
                    continue;
                }
                if case == "goal-drain" {
                    anyhow::ensure!(method == "turn/interrupt");
                    anyhow::ensure!(p["turnId"] == turn && p["threadId"] == thread);
                    send(
                        json!({"method":"thread/goal/updated","params":{"threadId":thread,"goal":{"status":"blocked"}}}),
                    )?;
                    send(json!({"method":"thread/goal/cleared","params":{"threadId":thread}}))?;
                }
                if method == "turn/steer" {
                    anyhow::ensure!(p["expectedTurnId"] == turn && p["threadId"] == thread);
                    let item = json!({"type":"userMessage","id":"input",
                        "clientId":p["clientUserMessageId"],"content":p["input"]});
                    if matches!(case, "cut-late" | "cut-unread") {
                        anyhow::ensure!(unread.replace(item).is_none(), "duplicate steer");
                        send(answer(json!({"turnId":turn})))?;
                        continue;
                    }
                    if case == "batch-refuse" {
                        match p["clientUserMessageId"].as_str() {
                            Some("m-read") => {
                                send(answer(json!({"turnId":turn})))?;
                                send(
                                    json!({"method":"item/started","params":{"threadId":thread,"turnId":turn,"item":item}}),
                                )?;
                                continue;
                            }
                            Some("m-first") => anyhow::ensure!(followup.is_none()),
                            _ => anyhow::bail!("steer overtook refused input"),
                        }
                    }
                    if case == "steer" {
                        for kind in ["item/started", "item/completed"] {
                            send(
                                json!({"method":kind,"params":{"threadId":thread,"turnId":turn,"item":item}}),
                            )?;
                        }
                    } else if case == "unread" {
                        // A subagent's echo must never count as the main turn reading the input.
                        send(
                            json!({"method":"thread/started","params":{"thread":{"id":"sub","parentThreadId":thread}}}),
                        )?;
                        send(
                            json!({"method":"item/started","params":{"threadId":"sub","turnId":turn,"item":item}}),
                        )?;
                    } else {
                        followup = p["input"][0]["text"]
                            .as_str()
                            .and_then(|s| s.split_once("\n\n"))
                            .map(|(_, body)| body.to_owned());
                    }
                }
                if method == "turn/interrupt" && case == "cut-late" {
                    let item = unread.take().expect("cut before steer");
                    send(
                        json!({"method":"item/started","params":{"threadId":thread,"turnId":turn,"item":item}}),
                    )?;
                }
                if method == "turn/steer" && matches!(case, "refuse" | "batch-refuse") {
                    send(
                        json!({"jsonrpc":"2.0","id":id,"error":{"message":"turn already ended"}}),
                    )?;
                } else {
                    send(answer(json!({"turnId":turn})))?;
                }
                if method == "turn/interrupt"
                    && matches!(case, "hang-interrupt" | "hang-until-resume")
                {
                    continue;
                }
                if method == "turn/interrupt" && case == "late-interrupt" {
                    // The receipt above has been flushed. Stay active past
                    // the ordinary grace before emitting the real turn end.
                    std::thread::sleep(std::time::Duration::from_secs(3));
                }
                let status = if method == "turn/interrupt" || case == "unread" {
                    "interrupted"
                } else {
                    "completed"
                };
                send(
                    json!({"method":"turn/completed","params":{"threadId":thread,"turn":{"id":turn,"status":status}}}),
                )?;
            }
            ("claude" | "claude-code", "user") => {
                if case == "claude-echo" {
                    let prompt = frame["message"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default();
                    let word = prompt
                        .split_whitespace()
                        .last()
                        .unwrap_or_default()
                        .to_owned();
                    if word == "shorten" {
                        anyhow::ensure!(compacted && !prompt.contains("/compact"));
                    }
                    compacted = prompt == "/compact";
                    anyhow::ensure!(!claude_eaten, "Synthetic child stopped");
                    claude_round += 1;
                    let session = |other: bool| if other { "another" } else { thread.as_str() };
                    send(json!({"type":"command_lifecycle","state":"started"}))?;
                    send(
                        json!({"type":"system","subtype":"init","session_id":session(word == "other")}),
                    )?;
                    if word == "late" {
                        send(json!({"type":"assistant","message":{"id":"wake",
            "content":[{"type":"text","text":"Unasked"}]}}))?;
                        send(json!({"type":"result","subtype":"success","result":"Unasked"}))?;
                    }
                    if word == "stale" {
                        send(
                            json!({"type":"user","isReplay":true,"uuid":"old","message":frame["message"]}),
                        )?;
                        send(json!({"type":"result","subtype":"success","result":"Unasked"}))?;
                    }
                    let mut echo = json!({"type":"user","isReplay":true,"message":frame["message"],
        "session_id":session(word == "elsewhere")});
                    if word != "bare" {
                        echo["uuid"] = frame["uuid"].clone();
                    }
                    transcribe(&thread, &echo)?;
                    send(echo)?;
                    claude_eaten = word == "eat";
                    let answer = format!("Said {claude_round}: {word}");
                    send(
                        json!({"type":"assistant","message":{"id":format!("m{claude_round}"),
        "content":[{"type":"text","text":answer}]}}),
                    )?;
                    send(json!({"type":"result","subtype":"success","is_error":false,
        "result":answer,"stop_reason":"end_turn"}))?;
                    continue;
                }
                if case == "claude-missing-session" {
                    let body = frame["message"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default();
                    let has_notes = body.contains("Synthetic station policy");
                    let extra = body.ends_with("Also the QA result.");
                    let has_rules = body.contains("Synthetic checkout policy");
                    let full = body.contains("Confirm restored session");
                    let short = body.contains("Check subsequent resume");
                    if full || short {
                        anyhow::ensure!(claude_resume && !body.contains("New session."));
                        anyhow::ensure!(has_notes == full && has_rules == full);
                        anyhow::ensure!(
                            body.contains("Standing instructions and data are unchanged.") == short
                        );
                    } else if claude_resume {
                        if !extra {
                            anyhow::ensure!(!has_rules);
                            anyhow::ensure!(!body.contains("New session.") && !has_notes);
                            anyhow::ensure!(
                                body.contains("Current question")
                                    || body.contains("Continue the work")
                            );
                            continue;
                        }
                        anyhow::ensure!(frame["priority"] == "next");
                        send(json!({"type":"result","subtype":"error_during_execution",
                            "is_error":true,"num_turns":0,
                            "errors":[format!("No conversation found with session ID: {thread}")],
                            "usage":{"input_tokens":0,"output_tokens":0}}))?;
                        anyhow::bail!("Synthetic missing session");
                    }
                    anyhow::ensure!(frame["priority"].is_null());
                    transcribe(&thread, &frame)?;
                    send(frame.clone())?;
                    if body.contains("Current question") {
                        anyhow::ensure!(
                            body.contains("New session. The prior transcript is unavailable here.")
                                && has_notes
                                && has_rules
                        );
                        continue;
                    }
                    anyhow::ensure!(
                        full || short
                            || extra
                            || body.contains("Seed prior session") && has_notes && has_rules
                    );
                    send(json!({"type":"system","subtype":"init","session_id":thread,"tools":[]}))?;
                    send(
                        json!({"type":"assistant","message":{"id":"fixture","usage":{"input_tokens":105,"output_tokens":3},"content":[{"type":"text","text":text}]}}),
                    )?;
                    send(
                        json!({"type":"result","subtype":"success","result":text,"stop_reason":"end_turn"}),
                    )?;
                    continue;
                }
                transcribe(&thread, &frame)?;
                send(frame.clone())?;
                send(json!({"type":"system","subtype":"init","session_id":thread,"tools":[]}))?;
                if case == "claude-failed-tool" {
                    send(json!({"type":"assistant","message":{"id":"test","content":[
                            {"type":"tool_use","id":"check","name":"Bash",
                             "input":{"command":"DEMO_TOKEN=private-sample-one cargo test"}}]}}))?;
                    send(json!({"type":"user","message":{"content":[
                            {"type":"tool_result","tool_use_id":"check","is_error":true,
                             "content":"Exit code 2\nBearer private-sample-two\nOne case failed"}]}}))?;
                }
                if matches!(case, "claude-shell" | "claude-unmatched-shell") {
                    let job = if case == "claude-shell" {
                        "fixture-job"
                    } else {
                        "unknown-job"
                    };
                    send(
                        json!({"type":"assistant","message":{"id":"shell","content":[
                        {"type":"tool_use","id":"task","name":"Bash","input":{"command":"echo fixture","run_in_background":true}}]}}),
                    )?;
                    send(
                        json!({"type":"system","subtype":"task_started","task_id":job,"tool_use_id":"task","is_backgrounded":true}),
                    )?;
                    send(json!({"type":"system","subtype":"background_tasks_changed",
                        "tasks":[{"task_id":job,"task_type":"local_bash","description":"Fixture shell"}]}))?;
                    send(
                        json!({"type":"result","subtype":"success","result":"Suite running.","stop_reason":"end_turn",
                        "usage":{"input_tokens":2,"output_tokens":1}}),
                    )?;
                    continue;
                }
                if case == "claude-background" {
                    if frame["priority"].is_null() {
                        send(
                            json!({"type":"assistant","message":{"id":"launch","content":[
                            {"type":"tool_use","id":"agent","name":"Agent",
                            "input":{"run_in_background":true}}]}}),
                        )?;
                        send(
                            json!({"type":"system","subtype":"task_started","task_id":"job",
                            "tool_use_id":"agent","is_backgrounded":true}),
                        )?;
                        send(json!({"type":"system","subtype":"background_tasks_changed",
                            "tasks":[{"task_id":"job","task_type":"local_agent"}]}))?;
                        send(json!({"type":"result","result":"Started.",
                            "usage":{"input_tokens":4,"output_tokens":2}}))?;
                    } else {
                        anyhow::ensure!(frame["priority"] == "next");
                        anyhow::ensure!(
                            frame["message"]["content"][0]["text"]
                                .as_str()
                                .is_some_and(|text| text.ends_with("continue"))
                        );
                        send(json!({"type":"result","result":"Updated.",
                            "usage":{"input_tokens":3,"output_tokens":1}}))?;
                        send(json!({"type":"system","subtype":"task_notification",
                            "task_id":"job","status":"completed"}))?;
                        send(json!({"type":"system","subtype":"background_tasks_changed",
                            "tasks":[]}))?;
                    }
                    continue;
                }
                if case == "drain-wait"
                    && !frame["message"]["content"][0]["text"]
                        .as_str()
                        .is_some_and(|text| text.trim_end().ends_with("Seed prior session"))
                {
                    let home = std::env::current_dir()?;
                    anyhow::ensure!(
                        home.parent()
                            .is_some_and(|dir| dir.ends_with("runner-state/work"))
                            && home
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|v| Uuid::parse_str(v).is_ok())
                    );
                    if claude_resume {
                        let marker = home.join(".drain-interrupt").symlink_metadata()?;
                        anyhow::ensure!(marker.is_file() && marker.len() > 0);
                        let text = "Resumed report";
                        send(
                            json!({"type":"assistant","message":{"id":"finished","role":"assistant",
                            "content":[{"type":"text","text":text}]}}),
                        )?;
                        send(json!({"type":"result","subtype":"success","is_error":false,
                            "result":text,"stop_reason":"end_turn"}))?;
                        continue;
                    }
                    drain_observer =
                        Some(std::fs::File::create_new(home.join(".drain-interrupt"))?);
                    send(
                        json!({"type":"assistant","message":{"id":"draft","role":"assistant",
                        "content":[{"type":"text","text":"Unfinished report"}]}}),
                    )?;
                    continue;
                }
                if matches!(
                    case,
                    "progress-only" | "early-tool" | "nested-tool" | "after-tool"
                ) {
                    let call = json!({"type":"tool_use","name":"Read","id":"read","input":{}});
                    let block = json!({"type":"text","text":"Checking the report."});
                    if case == "progress-only" {
                        send(
                            json!({"type":"assistant","message":{"id":"draft","content":[block,call]}}),
                        )?;
                    } else {
                        send(
                            json!({"type":"assistant","message":{"id":"draft","content":[block]}}),
                        )?;
                        let parent = (case == "nested-tool").then_some("child");
                        send(json!({"type":"stream_event","parent_tool_use_id":parent,
                            "event":{"type":"content_block_start","content_block":call}}))?;
                        if case == "after-tool" {
                            send(
                                json!({"type":"assistant","message":{"id":"last","content":[{"type":"text","text":text}]}}),
                            )?;
                            send(
                                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read","content":"Done"}]}}),
                            )?;
                        }
                    }
                    send(json!({"type":"result","subtype":"success","is_error":false}))?;
                    continue;
                }
                if case == "goal-task" {
                    anyhow::ensure!(
                        frame.get("priority").is_none(),
                        "task frame marked as steer"
                    );
                }
                if case == "goal-task"
                    && let Some(objective) = frame["message"]["content"][0]["text"]
                        .as_str()
                        .and_then(|s| s.strip_prefix("/goal "))
                {
                    send(
                        json!({"type":"attachment","uuid":"goal-sentinel","attachment":{"type":"goal_status","sentinel":true,"condition":objective}}),
                    )?;
                    continue;
                }
                if case == "voice"
                    && frame["message"]["content"][0]["text"]
                        .as_str()
                        .is_some_and(|s| s.trim_end().ends_with("Stall"))
                {
                    send(
                        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Waiting"}}}),
                    )?;
                    continue;
                }
                if case == "hang" {
                    continue;
                }
                if case == "flight-metrics" {
                    send(
                        json!({"type":"stream_event","event":{"type":"content_block_delta",
                        "delta":{"type":"thinking_delta","thinking":"hidden fixture"}}}),
                    )?;
                    for (request, count) in [("one", 1), ("one", 2), ("two", 3), ("three", 4)] {
                        send(
                            json!({"type":"stream_event","event":{"type":"message_start",
                            "message":{"id":request,"usage":{"input_tokens":count,"output_tokens":1}}}}),
                        )?;
                    }
                }
                if case == "limit" {
                    send(
                        json!({"type":"result","is_error":true,"result":"rate limit exceeded","api_error_status":429}),
                    )?;
                    continue;
                }
                send(
                    json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}}),
                )?;
                send(
                    json!({"type":"assistant","message":{"id":"a","role":"assistant","content":[{"type":"text","text":text}]}}),
                )?;
                send(
                    json!({"type":"result","subtype":"success","is_error":false,"result":text,"stop_reason":"end_turn"}),
                )?;
            }
            ("claude" | "claude-code", "control_request") => {
                if let Some(mut observer) = drain_observer.take() {
                    anyhow::ensure!(frame["request"]["subtype"] == "interrupt");
                    let received =
                        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
                    writeln!(observer, "{}", received.as_micros())?;
                }
                send(
                    json!({"type":"control_response","response":{"subtype":"success","request_id":frame["request_id"],"response":{}}}),
                )?;
                send(json!({"type":"result","subtype":"success","result":""}))?;
            }
            ("antigravity" | "agy", "session/new" | "session/resume" | "session/load") => {
                if matches!(case, "acp-late-silent" | "acp-late-slow") {
                    match (method, p["sessionId"].as_str()) {
                        ("session/load", Some("first-provider")) => {
                            resumed = true;
                            if case == "acp-late-silent" {
                                continue;
                            }
                            std::thread::sleep(std::time::Duration::from_secs(3));
                            thread = "first-provider".into();
                        }
                        ("session/new", None) => {
                            thread = if resumed {
                                "replacement-provider"
                            } else {
                                "first-provider"
                            }
                            .into()
                        }
                        _ => anyhow::bail!("unexpected fixture request"),
                    }
                    send(answer(json!({"sessionId":thread,"configOptions":[]})))?;
                    continue;
                }
                if case.starts_with("acp-pair-") {
                    match (method, p["sessionId"].as_str()) {
                        ("session/load", Some("old-provider")) => {
                            resume_calls += 1;
                            resumed = true;
                            send(json!({"id":id,"error":{"code":-32603,"message":"Unavailable"}}))?;
                            continue;
                        }
                        ("session/load", Some("new-provider")) => {
                            resumed = true;
                            thread = "new-provider".into();
                        }
                        ("session/new", None) => {
                            thread = if resumed {
                                "new-provider"
                            } else {
                                "old-provider"
                            }
                            .into()
                        }
                        _ => anyhow::bail!("unexpected synthetic ACP load"),
                    }
                    send(answer(json!({"sessionId":thread,"configOptions":[]})))?;
                    continue;
                }
                if let Some(old) = p["sessionId"].as_str() {
                    resumed = true;
                    if case == "acp-refuse-replacement" {
                        send(json!({"id":id,"error":{"code":-32603,"message":"Unavailable"}}))?;
                        continue;
                    }
                    thread = old.into();
                }
                if matches!(case, "acp-limited" | "acp-held-limit") {
                    if method == "session/new" {
                        thread = "acp-fixture-provider".to_owned();
                    } else {
                        anyhow::ensure!(
                            method == "session/load" && p["sessionId"] == "acp-fixture-provider"
                        );
                    }
                }
                send(answer(json!({"sessionId":thread,"configOptions":[]})))?;
            }
            ("antigravity" | "agy", "session/set_config_option") => {
                let mut level = "high";
                if p["configId"] == "model" {
                    if case == "acp-refuse-model" {
                        send(json!({"jsonrpc":"2.0","id":id,
                            "error":{"code":-32602,"message":"Invalid config option"}}))?;
                        continue;
                    }
                    acp_model = p["value"].clone();
                } else if case == "acp-bare-effort" {
                    send(answer(json!({})))?;
                    continue;
                } else {
                    level = p["value"].as_str().unwrap_or("high");
                }
                send(answer(json!({"configOptions":[
                    {"type":"select","id":"model","currentValue":acp_model,"options":[{"value":acp_model}]},
                    {"type":"select","id":"thinking","category":"thought_level","currentValue":level,
                        "options":[{"value":"minimal"},{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"},{"value":"max"}]}
                ]})))?;
            }
            ("antigravity" | "agy", "") if waiting_for_cancel && id == "late-approval" => {
                let expected = if case == "parked-reply" {
                    json!({"outcome":"selected","optionId":"permit"})
                } else {
                    json!({"outcome":"cancelled"})
                };
                anyhow::ensure!(
                    frame
                        == json!({"jsonrpc":"2.0","id":"late-approval","result":{"outcome":expected}})
                );
                waiting_for_cancel = false;
                approval_cancelled = true;
            }
            ("antigravity" | "agy", "session/prompt") if case.starts_with("acp-pair-") => {
                let body = p["prompt"][0]["text"].as_str().unwrap_or_default();
                anyhow::ensure!(p["sessionId"] == thread);
                let home = std::env::current_dir()?;
                anyhow::ensure!(
                    home.parent()
                        .is_some_and(|dir| dir.ends_with("runner-state/work"))
                        && home
                            .file_name()
                            .and_then(|v| v.to_str())
                            .is_some_and(|v| Uuid::parse_str(v).is_ok())
                );
                std::fs::File::create_new(home.join(format!(".acp-prompt-{}", Uuid::new_v4())))?;
                if body.trim_end().ends_with("Seed ACP fixture") {
                    anyhow::ensure!(!resumed && thread == "old-provider");
                } else if body.contains("Read replacement") {
                    anyhow::ensure!(resumed && thread == "new-provider" && resume_calls == 0);
                    // Keep only marker counts, never the prompt.
                    let mut history = std::fs::File::create_new(home.join(".acp-history"))?;
                    for marker in [
                        "Seed boundary",
                        "Earlier contribution",
                        "Replacement boundary",
                        "New contribution",
                    ] {
                        write!(history, "{}", body.matches(marker).count())?;
                    }
                } else {
                    anyhow::ensure!(resumed && thread == "new-provider" && resume_calls == 1);
                    if case == "acp-pair-refusal" {
                        send(json!({"id":id,"error":{"code":-32603,"message":"Unavailable"}}))?;
                        continue;
                    }
                    if case == "acp-pair-work" {
                        send(
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,
                            "update":{"sessionUpdate":"agent_message_chunk","messageId":"a",
                            "content":{"type":"text","text":"Synthetic partial"}}}}),
                        )?;
                        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                        while !std::path::Path::new(".finish-synthetic-turn").is_file() {
                            anyhow::ensure!(
                                std::time::Instant::now() < until,
                                "fixture marker absent"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    }
                }
                send(answer(json!({"stopReason":"end_turn"})))?;
            }
            ("antigravity" | "agy", "session/prompt")
                if matches!(case, "acp-limited" | "acp-held-limit") =>
            {
                let body = p["prompt"][0]["text"].as_str().unwrap_or_default();
                if body.contains("Seed ACP fixture") {
                    anyhow::ensure!(!resumed);
                    send(
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,
                        "update":{"sessionUpdate":"agent_message_chunk","messageId":"a",
                        "content":{"type":"text","text":"Synthetic reply"}}}}),
                    )?;
                    send(answer(json!({"stopReason":"end_turn"})))?;
                    continue;
                }
                if body.contains("Require ACP load") {
                    anyhow::ensure!(resumed && p["sessionId"] == "acp-fixture-provider");
                }
                if case == "acp-held-limit" {
                    send(
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,
                        "update":{"sessionUpdate":"agent_message_chunk","messageId":"a",
                        "content":{"type":"text","text":"Synthetic partial"}}}}),
                    )?;
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while !std::path::Path::new(".finish-synthetic-turn").is_file() {
                        anyhow::ensure!(std::time::Instant::now() < until, "fixture marker absent");
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,
                    "message":"RESOURCE_EXHAUSTED (code 429): Slow down. retryDelay:30s"}}))?;
            }
            ("antigravity" | "agy", "session/prompt") => {
                anyhow::ensure!(!waiting_for_cancel, "unanswered idle permission");
                if matches!(case, "acp-broken" | "acp-broken-silent") {
                    let prompt = p["prompt"][0]["text"].as_str().unwrap_or_default();
                    if acp_model == "damaged" {
                        send(json!({"jsonrpc":"2.0","method":"session/update",
                            "params":{"sessionId":thread,"update":{"sessionUpdate":"fixture_step"}}}))?;
                        if case == "acp-broken" {
                            send(answer(json!({"stopReason":"end_turn"})))?;
                        }
                        continue;
                    }
                    if prompt.contains("recover fixture") {
                        anyhow::ensure!(!resumed && prompt.contains("earlier public fixture"));
                        anyhow::ensure!(!prompt.contains("limited fixture"));
                    }
                }
                if case == "acp-refuse-replacement" && resumed {
                    let prompt = p["prompt"][0]["text"].as_str().unwrap_or_default();
                    anyhow::ensure!(prompt.contains("earlier public fixture"));
                    anyhow::ensure!(!prompt.contains("limited fixture"));
                    send(json!({"id":id,"error":{"code":-32603,
                        "message":"Replacement refused token=fixture-canary"}}))?;
                    continue;
                }
                let text = if approval_cancelled && case == "parked-reply" {
                    "fixture acknowledged"
                } else if approval_cancelled {
                    "permission cancelled"
                } else {
                    text
                };
                pending = id.clone();
                if case == "hang" {
                    continue;
                }
                send(
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,"update":{"sessionUpdate":"agent_message_chunk","messageId":"a","content":{"type":"text","text":text}}}}),
                )?;
                if case == "acp-silent" {
                    continue;
                }
                send(answer(json!({"stopReason":"end_turn"})))?;
                if matches!(case, "parked-prefix" | "parked-reply") && !approval_cancelled {
                    send(
                        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,
                        "update":{"sessionUpdate":"agent_message_chunk","messageId":"late",
                        "content":{"type":"text","text":"Deferred note"}}}}),
                    )?;
                }
                if case == "parked-reply" && !approval_cancelled {
                    waiting_for_cancel = true;
                    send(
                        json!({"jsonrpc":"2.0","id":"late-approval","method":"session/request_permission",
                        "params":{"sessionId":thread,"toolCall":{"toolCallId":"fixture","title":"Check the fixture"},
                        "options":[{"kind":"allow_once","optionId":"permit"}]}}),
                    )?;
                }
                if matches!(case, "parked-permission" | "parked-prefix") && !approval_cancelled {
                    waiting_for_cancel = true;
                    send(
                        json!({"jsonrpc":"2.0","id":"late-approval","method":"session/request_permission",
                        "params":{"sessionId":thread,"options":[{"kind":"allow_once","optionId":"permit"}]}}),
                    )?;
                }
            }
            ("antigravity" | "agy", "session/cancel") => {
                send(json!({"jsonrpc":"2.0","id":pending,"result":{"stopReason":"cancelled"}}))?
            }
            ("pi", "set_thinking_level") => {
                anyhow::ensure!(
                    frame.get("id").is_none()
                        && matches!(frame["level"].as_str(), Some("low" | "high" | "max"))
                );
                send(json!({"type":"response","command":method,"success":true}))?;
            }
            ("pi", "compact") => {
                if case == "compact-refusal" {
                    send(
                        json!({"type":"response","command":"compact","id":id,"success":false,"error":"synthetic refusal"}),
                    )?;
                    continue;
                }
                compacted = true;
                send(json!({"type":"response","command":"compact","id":id,"success":true}))?;
                let mut result = json!({"summary":"Synthetic summary"});
                if case == "compact-check" {
                    result["usage"] = json!({"input":32,"output":8,"totalTokens":40});
                }
                send(json!({"type":"compaction_end","reason":"manual","result":result}))?;
            }
            ("pi", "steer") if case.starts_with("pi-ack-") => {
                anyhow::ensure!(pi_round == 1 && followup.is_none(), "repeated Pi steer");
                let supplied = frame["message"].as_str().unwrap_or_default();
                anyhow::ensure!(supplied.ends_with(": continue"));
                followup = Some(supplied.to_owned());
                if case == "pi-ack-reject" {
                    send(
                        json!({"type":"response","command":"steer","id":id,"success":false,"error":"fixture refusal"}),
                    )?;
                } else {
                    send(
                        json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Before settlement"}],"stopReason":"stop"}}),
                    )?;
                    send(json!({"type":"agent_end"}))?;
                    send(json!({"type":"agent_settled"}))?;
                    send(json!({"type":"response","command":"steer","id":id,"success":true}))?;
                }
            }
            ("pi", "prompt" | "steer" | "clear_queue" | "abort") if case == "pi-queue-stop" => {
                let mut data = json!({});
                if method == "prompt" {
                    pi_round += 1;
                    anyhow::ensure!(pi_round == 1, "turn started after a stop");
                } else if method == "steer" {
                    let text = frame["message"].as_str().unwrap_or_default().to_owned();
                    anyhow::ensure!(followup.replace(text).is_none(), "second steer");
                } else if method == "clear_queue" {
                    data = json!({"steering":followup.take().into_iter().collect::<Vec<_>>(),
            "followUp":[]});
                }
                send(
                    json!({"type":"response","command":method,"id":id,"success":true,"data":data}),
                )?;
                if matches!(method, "steer" | "clear_queue") {
                    let queued: Vec<_> = followup.iter().collect();
                    send(json!({"type":"queue_update","steering":queued,"followUp":[]}))?;
                }
                if method == "abort" {
                    // Older Pi versions run whatever an abort finds in the queue.
                    if followup.take().is_some() {
                        send(json!({"type":"message_end","message":{"role":"assistant",
                "content":[{"type":"text","text":"Ran after the stop"}],
                "stopReason":"stop"}}))?;
                    }
                    send(json!({"type":"agent_settled","aborted":true}))?;
                }
            }
            ("pi", "clear_queue") if case.starts_with("pi-ack-") => {
                anyhow::ensure!(pi_round == 1 && !id.is_null());
                let queued = followup.take().expect("cleared before steer");
                let steering = if case == "pi-ack-return" {
                    vec![queued]
                } else {
                    vec![]
                };
                send(
                    json!({"type":"response","command":"clear_queue","id":id,"success":true,"data":{"steering":steering}}),
                )?;
            }
            ("pi", "clear_queue") if !id.is_null() => {
                send(json!({"type":"response","command":"clear_queue","id":id,"success":true}))?;
            }
            ("pi", "prompt") if case == "pi-requests" => {
                send(json!({"type":"response","command":method,"id":id,"success":true}))?;
                for usage in [
                    json!({"input":5_000,"cacheRead":115_000,"output":2_000}),
                    json!({"input":"1000","cacheRead":50_000.0,"cacheWrite":400,"output":800}),
                ] {
                    send(json!({"type":"message_update","usage":usage}))?;
                    send(
                        json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":text}],"stopReason":"stop","usage":usage}}),
                    )?;
                }
                send(json!({"type":"agent_end"}))?;
                send(json!({"type":"agent_settled"}))?;
            }
            ("pi", "prompt" | "steer" | "abort") => {
                send(json!({"type":"response","command":method,"id":id,"success":true}))?;
                if case.starts_with("pi-ack-") && method == "prompt" {
                    pi_round += 1;
                    if pi_round == 1 {
                        continue;
                    }
                    anyhow::ensure!(
                        case == "pi-ack-return"
                            && pi_round == 2
                            && followup.is_none()
                            && frame["message"]
                                .as_str()
                                .is_some_and(|text| text.ends_with(": continue"))
                    );
                }
                if case == "hang" && method == "prompt" {
                    continue;
                }
                if case == "limit" && method == "prompt" {
                    send(json!({"type":"message_end","message":{"role":"assistant",
                        "content":[],"stopReason":"error","errorMessage":"Usage limit reached"}}))?;
                    send(json!({"type":"agent_end"}))?;
                    send(json!({"type":"agent_settled"}))?;
                    continue;
                }
                if case == "measure-prompt" {
                    if method == "prompt" {
                        send(
                            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Synthetic "}}),
                        )?;
                        continue;
                    }
                    anyhow::ensure!(
                        method == "steer"
                            && frame["message"]
                                .as_str()
                                .is_some_and(|s| s.ends_with("\n\n: continue")),
                        "missing barrier release"
                    );
                }
                if case == "compact-check" && method == "prompt" {
                    let input = frame["message"].as_str().unwrap_or_default();
                    anyhow::ensure!(
                        std::mem::take(&mut compacted) == input.contains("must compact first"),
                        "unexpected compaction order"
                    );
                    if input.contains("must compact first") {
                        anyhow::ensure!(
                            !input.contains("New session")
                                && !input.contains("could not be compacted"),
                            "resumed prompt described a replacement"
                        );
                    }
                }
                if case == "pi-fragments" && method == "prompt" {
                    // One small pipe write, so all four frames are queued before
                    // the reader can process the first one.
                    let mut burst = Vec::new();
                    for delta in ["Syn", "the", "tic ", "reply"] {
                        writeln!(
                            burst,
                            "{}",
                            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":delta}})
                        )?;
                    }
                    std::io::stdout().lock().write_all(&burst)?;
                }
                if case == "side-notes" && method == "prompt" {
                    let prompt = frame["message"].as_str().unwrap_or_default();
                    let expected = if prompt.contains("First fixture turn") {
                        (true, true, false)
                    } else if prompt.contains("Second fixture turn") {
                        (false, false, false)
                    } else {
                        anyhow::ensure!(prompt.contains("Third fixture turn"));
                        (false, false, true)
                    };
                    anyhow::ensure!(prompt.ends_with("\n\nFixture run header"));
                    anyhow::ensure!(
                        (
                            prompt.contains("Pipeline rule A"),
                            prompt.contains("Stage rule B"),
                            prompt.contains("Stage rule C")
                        ) == expected,
                        "unexpected side session notes"
                    );
                }
                if case == "pi-retained" && method == "prompt" {
                    pi_round += 1;
                    let input = frame["message"].as_str().unwrap_or_default();
                    anyhow::ensure!(
                        input.contains("Standing instructions and data are unchanged")
                            == (pi_round > 1)
                    );
                    anyhow::ensure!(input.contains("synthetic stage policy") == (pi_round == 1));
                    anyhow::ensure!(!input.contains("New session") && !compacted);
                    send(json!({"type":"message_end","message":{"role":"assistant",
                        "content":[{"type":"text","text":format!("Prompt {pi_round}")}],
                        "stopReason":"stop","usage":{"totalTokens":360,"input":348,"output":12}}}))?;
                } else if case == "restore-notes" && method != "abort" {
                    let has_note = frame["message"]
                        .as_str()
                        .is_some_and(|s| s.contains("synthetic stage policy"));
                    if method == "prompt" {
                        pi_round += 1;
                        anyhow::ensure!(has_note == (pi_round != 2), "unexpected prompt policy");
                        if pi_round == 2 {
                            send(
                                json!({"type":"compaction_end","reason":"auto","result":{"summary":"fixture"}}),
                            )?;
                            continue;
                        }
                    } else {
                        anyhow::ensure!(pi_round == 2 && has_note, "missing restored policy");
                    }
                    send(
                        json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":text}],"stopReason":"stop","usage":{"totalTokens":120,"input":100,"output":20}}}),
                    )?;
                } else if method != "abort" {
                    send(
                        json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":text}],"stopReason":"stop"}}),
                    )?;
                }
                send(json!({"type":"agent_end"}))?;
                send(json!({"type":"agent_settled"}))?;
            }
            _ if !id.is_null() => send(answer(json!({})))?,
            _ => (),
        }
    }
    Ok(())
}
