//! The fixed fake CLI speaks a small, ordered subset of each output protocol.
//! Input is one private JSON request over stdin. No provider is discovered.
use crate::services::workers::{claude_result, valid_rewrite};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
    process::{ExitCode, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

const LIMIT: usize = 256 * 1024;
const CASES: &[&str] = &[
    "success",
    "permission",
    "tool",
    "quota",
    "overflow",
    "mismatch",
    "error",
    "timeout",
];

fn request(job: &Value) -> Option<Value> {
    let runtime = valid_rewrite(job)?;
    let kind = job["subscription"]["kind"].as_str()?;
    match (runtime, kind) {
        ("claude", "claude_token" | "claude_login")
        | ("codex", "codex_login")
        | ("antigravity", "antigravity_login") => {}
        _ => return None,
    }
    let case = job.get("fixture").map_or(Some("success"), Value::as_str)?;
    if !CASES.contains(&case)
        || job.as_object()?.keys().any(|k| {
            !matches!(
                k.as_str(),
                "id" | "model" | "system" | "source" | "subscription" | "fixture"
            )
        })
    {
        return None;
    }
    let model = job["model"].as_str()?;
    let low = runtime == "codex" || matches!(model, "claude-sonnet-5-6" | "claude-haiku-5-5");
    Some(json!({
        "runtime":runtime, "kind":kind, "fixture":case, "model":model,
        "system":job["system"], "source":job["source"],
        "effort":low.then_some("low"), "tools":[], "persist":false, "network":false
    }))
}

pub(super) async fn run(root: &Path, job: &Value) -> Option<String> {
    let input = request(job)?;
    let runtime = input["runtime"].as_str()?;
    let temp = tempfile::Builder::new()
        .prefix("inbox-")
        .tempdir_in(root)
        .ok()?;
    let dir = temp.path();
    for name in ["home", "config", "work", "tmp", "cache"] {
        fs::create_dir(dir.join(name)).ok()?;
    }
    let mut command = Command::new(env::current_exe().ok()?);
    command
        .arg("__inbox")
        .current_dir(dir.join("work"))
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("USERPROFILE", dir.join("home"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("TMPDIR", dir.join("tmp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match runtime {
        "claude" => command.env("CLAUDE_CONFIG_DIR", dir.join("config")),
        "codex" => command.env("CODEX_HOME", dir.join("config")),
        _ => &mut command,
    };
    let mut child = command.spawn().ok()?;
    let cap = if runtime == "claude" {
        LIMIT
    } else {
        8 * LIMIT
    };
    let exchange = async {
        let mut stdin = child.stdin.take()?;
        stdin
            .write_all(&serde_json::to_vec(&input).ok()?)
            .await
            .ok()?;
        drop(stdin);
        let mut bytes = Vec::new();
        child
            .stdout
            .take()?
            .take(cap as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() > cap || !child.wait().await.ok()?.success() {
            return None;
        }
        decode(runtime, &input["model"], &bytes)
    };
    let budget = if input["fixture"] == "timeout" {
        Duration::from_millis(250)
    } else {
        Duration::from_secs(25)
    };
    let result = timeout(budget, exchange).await.ok().flatten();
    if result.is_none() {
        let _ = child.kill().await;
    }
    result
}

fn decode(runtime: &str, model: &Value, bytes: &[u8]) -> Option<String> {
    if runtime == "claude" {
        return claude_result(&serde_json::from_slice(bytes).ok()?);
    }
    let mut frames = std::str::from_utf8(bytes).ok()?.lines().map(|s| {
        if s.len() > LIMIT {
            return None;
        }
        let v: Value = serde_json::from_str(s).ok()?;
        (v.is_object() && v.get("error").is_none()).then_some(v)
    });
    let first = frames.next()??;
    if first["id"] != 1 || first["result"]["model"] != *model || first.get("method").is_some() {
        return None;
    }
    let config = &first["result"];
    let codex = runtime == "codex";
    if codex {
        if config["thread"]["id"] != "t"
            || config["modelProvider"] != "openai"
            || config["approvalPolicy"] != "untrusted"
            || config["sandbox"] != json!({"type":"readOnly","networkAccess":false})
        {
            return None;
        }
    } else if config["sessionId"] != "s" {
        return None;
    }
    let mut text = String::new();
    let mut done = false;
    for (i, frame) in frames.enumerate() {
        let frame = frame?;
        if done || i >= 4095 {
            return None;
        }
        let params = &frame["params"];
        if frame.get("id").is_some() {
            if codex
                || frame["id"] != 2
                || frame.get("method").is_some()
                || frame["result"]["stopReason"] != "end_turn"
            {
                return None;
            }
            done = true;
        } else if codex && params["threadId"] == "t" && params["turnId"] == "r" {
            match frame["method"].as_str()? {
                "item/agentMessage/delta" => text.push_str(params["delta"].as_str()?),
                "item/completed" if params["item"]["type"] == "agentMessage" => {
                    if params["item"]["phase"] != "commentary" {
                        text = params["item"]["text"].as_str()?.to_owned();
                    }
                }
                "turn/completed"
                    if params["turn"]["id"] == "r"
                        && params["turn"]["status"] == "completed"
                        && params["turn"]["error"].is_null() =>
                {
                    done = true
                }
                _ => return None,
            }
        } else if !codex
            && params["sessionId"] == "s"
            && frame["method"] == "session/update"
            && params["update"]["sessionUpdate"] == "agent_message_chunk"
            && params["update"]["content"]["type"] == "text"
        {
            text.push_str(params["update"]["content"]["text"].as_str()?);
        } else {
            return None;
        }
        if text.len() > 4096 {
            return None;
        }
    }
    (done && !text.trim().is_empty()).then_some(text)
}

pub fn child() -> ExitCode {
    match emit() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn emit() -> Result<()> {
    let input: Value = serde_json::from_reader(io::stdin().lock().take(2 * 1024 * 1024))?;
    ensure!(input["network"] == false && input["persist"] == false && input["tools"] == json!([]));
    ensure!(env::var_os("HUB_TOKEN").is_none() && env::var_os("PATH").is_none());
    let cwd = env::current_dir()?;
    ensure!(cwd.ends_with("work") && fs::read_dir(&cwd)?.next().is_none());
    let root = cwd.parent().context("missing workspace")?;
    for (key, name) in [
        ("HOME", "home"),
        ("TMPDIR", "tmp"),
        ("XDG_CONFIG_HOME", "config"),
    ] {
        ensure!(
            fs::canonicalize(env::var_os(key).context("missing directory")?)? == root.join(name)
        );
    }
    let runtime = input["runtime"].as_str().context("missing runtime")?;
    let case = input["fixture"].as_str().context("missing case")?;
    ensure!(CASES.contains(&case));
    if case == "timeout" {
        std::thread::sleep(Duration::from_secs(30));
        return Ok(());
    }
    let data: Value = serde_json::from_str(input["source"].as_str().context("missing source")?)?;
    let count = data.as_array().map_or(1, Vec::len);
    let label = match runtime {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => anyhow::bail!("unknown runtime"),
    };
    let result = if case == "overflow" {
        "x".repeat(4097)
    } else {
        json!({"ask":format!("Review {count} synthetic items"),"context":label}).to_string()
    };
    let model = if case == "mismatch" {
        Value::Null
    } else {
        input["model"].clone()
    };
    let mut out = io::stdout().lock();
    let mut send = |v: Value| writeln!(out, "{v}");
    if runtime == "claude" {
        let mut reply = json!({"type":"result","subtype":"success","result":result});
        match case {
            "tool" => reply["tools"] = json!(["fixture"]),
            "permission" => reply["permission"] = json!(true),
            "success" | "overflow" => {}
            _ => reply["is_error"] = json!(true),
        }
        send(reply)?;
    } else if runtime == "codex" {
        send(
            json!({"id":1,"result":{"model":model,"thread":{"id":"t"},"modelProvider":"openai",
            "approvalPolicy":"untrusted","sandbox":{"type":"readOnly","networkAccess":false}}}),
        )?;
        match case {
            "permission" => send(json!({"id":7,"method":"item/permissions/requestApproval"}))?,
            "tool" => send(
                json!({"method":"item/completed","params":{"threadId":"t","turnId":"r",
                "item":{"type":"commandExecution"}}}),
            )?,
            "error" | "quota" => send(json!({"method":"error"}))?,
            _ => {}
        }
        send(
            json!({"method":"item/completed","params":{"threadId":"t","turnId":"r",
            "item":{"type":"agentMessage","text":result}}}),
        )?;
        send(
            json!({"method":"turn/completed","params":{"threadId":"t","turnId":"r",
            "turn":{"id":"r","status":"completed"}}}),
        )?;
    } else {
        send(json!({"id":1,"result":{"sessionId":"s","model":model}}))?;
        match case {
            "permission" => send(json!({"id":7,"method":"session/request_permission"}))?,
            "tool" => send(json!({"method":"session/update","params":{"sessionId":"s",
                "update":{"sessionUpdate":"tool_call"}}}))?,
            "quota" | "error" => send(json!({"id":2,"error":{"code":429}}))?,
            _ => {}
        }
        for text in [" ", &result] {
            send(json!({"method":"session/update","params":{"sessionId":"s",
                "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}}))?;
        }
        send(json!({"id":2,"result":{"stopReason":"end_turn"}}))?;
    }
    Ok(())
}
