use anyhow::Result;
use runner_rust::hub::Hub;
use runner_rust::integrations::{Integrations, Lease};
use runner_rust::providers::{Adapter, Effect, choices};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::process::Command;

// Observe the generated command and private files without spawning a child.
fn prepare(home: &Path, lease: &Lease, config: Value) -> Result<(Adapter, PathBuf)> {
    let mut adapter = Adapter::new("pi", config)?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.env_clear().envs(lease.environment());
    adapter.configure_mcp("pi", lease, home, &mut cmd)?;
    let path = cmd
        .as_std()
        .get_envs()
        .find(|(name, _)| *name == "PI_CODING_AGENT_DIR")
        .and_then(|(_, value)| value)
        .unwrap();
    assert!(Path::new(path).starts_with(home));
    Ok((adapter, PathBuf::from(path)))
}

fn read(dir: &Path, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&std::fs::read(dir.join(name))?)?)
}

fn integrations(home: &Path) -> Result<Integrations> {
    Integrations::new(Hub::new("http://127.0.0.1:12991")?, home)
}

#[tokio::test]
async fn gateway_settings_and_catalog_share_the_selected_window() -> Result<()> {
    let home = tempfile::tempdir()?;
    let config = json!({
        "runtime":"pi", "model":"  tico-medium-1.0 ", "compact_at":750_000,
        "gateway_limits":{
            "tico-medium-1.0":{"contextWindow":1_000_000,"maxTokens":128_000},
            "tico-low-1.0":{"maxTokens":64_000},
            "tico-high-1.0":{"maxTokens":-2,"contextWindow":"600000"}
        },
        "gateway_inputs":{"tico-medium-1.0":["text","image","pdf"],"tico-high-1.0":"image"},
        "synthetic_integrations":{"gateway":true},
        "TICOAI_GATEWAY_URL":"https://untrusted.invalid",
        "TICOAI_GATEWAY_KEY":"ignored-fixture"
    });
    let relay = integrations(home.path())?;
    let lease = relay.start_turn("gateway", &config).await?;
    let (adapter, dir) = prepare(home.path(), &lease, config)?;
    assert_eq!(read(&dir, "mcp.json")?, json!({"mcpServers":{}}));
    assert_eq!(
        read(&dir, "settings.json")?,
        json!({
            "retry":{"enabled":false}, "shellCommandPrefix":"unset TICOAI_GATEWAY_KEY",
            "compaction":{"reserveTokens":250_000}
        })
    );
    let catalog = read(&dir, "models.json")?;
    let gateway = &catalog["providers"]["tico"];
    let env = lease.environment();
    assert_eq!(gateway["baseUrl"], env["TICOAI_GATEWAY_URL"]);
    assert_eq!(gateway["apiKey"], "$TICOAI_GATEWAY_KEY");
    assert_eq!(gateway["api"], "openai-completions");
    assert!(!catalog.to_string().contains(&env["TICOAI_GATEWAY_KEY"]));
    assert!(!catalog.to_string().contains("ignored-fixture"));
    let rows = gateway["models"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    let find = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap();
    let selected = find("tico-medium-1.0");
    assert_eq!(selected["contextWindow"], 1_000_000);
    assert_eq!(selected["maxTokens"], 128_000);
    assert_eq!(selected["input"], json!(["text", "image"]));
    assert_eq!(find("tico-low-1.0")["maxTokens"], 64_000);
    for id in ["tico-high-1.0", "tico-xhigh-fast-1.0"] {
        let row = find(id);
        assert_eq!(row["input"], json!(["text"]));
        assert_eq!(row["contextWindow"], 200_000);
        assert_eq!(row["maxTokens"], 32_000);
        assert_eq!(row["reasoning"], true);
        assert_eq!(row["thinkingLevelMap"]["max"], "xhigh");
    }
    drop(adapter);
    assert!(!dir.exists());
    Ok(())
}

#[tokio::test]
async fn gateway_fallback_uses_its_own_limits_and_reserve_bounds() -> Result<()> {
    let home = tempfile::tempdir()?;
    let relay = integrations(home.path())?;
    let lease = relay
        .start_turn(
            "reserve",
            &json!({"synthetic_integrations":{"gateway":true}}),
        )
        .await?;
    for (window, target, expected) in [
        (200_000, json!(150_000), 50_000),
        (200_000, json!(250_000), 16_384),
        (200_000, json!(10), 100_000),
        (200_000, Value::Null, 16_384),
        (100_000, json!(50_000), 16_384),
        (1_000_000, json!(600_000), 400_000),
        (1_000_000, json!(" 600000 "), 400_000),
        (1_000_000, json!(600_000.8), 400_000),
        (1_000_000, json!(0), 750_000),
        (1_000_000, json!("invalid"), 750_000),
        (0, json!(150_000), 50_000),
    ] {
        let config = json!({
            "runtime":"claude", "gateway_ready":true, "compact_at":target,
            "default_fallbacks":[{"harness":"pi","model":"tico-low-1.0","compact_at":170_000}],
            "gateway_fallback":"tico-future-2.0",
            "gateway_limits":{"tico-future-2.0":{"contextWindow":window}},
            "gateway_inputs":{"tico-future-2.0":["image","pdf"]}
        });
        let (_adapter, dir) = prepare(home.path(), &lease, choices(&config)[1].clone())?;
        let settings = read(&dir, "settings.json")?;
        assert_eq!(settings["compaction"]["reserveTokens"], expected);
        let catalog = read(&dir, "models.json")?;
        let rows = catalog["providers"]["tico"]["models"].as_array().unwrap();
        assert_eq!(rows.len(), 11);
        assert_eq!(rows[10]["id"], "tico-future-2.0");
        assert_eq!(rows[10]["name"], "tico-future-2.0");
        assert_eq!(rows[10]["input"], json!(["text", "image"]));
    }
    Ok(())
}

#[tokio::test]
async fn openrouter_defers_to_pi_even_with_gateway_metadata() -> Result<()> {
    let home = tempfile::tempdir()?;
    let config = json!({
        "runtime":"pi", "model":"kimi-k3", "compact_at":120_000,
        "gateway_limits":{"kimi-k3":{"contextWindow":500_000}},
        "tools":[{"service":"notes","mcp":{"url":"https://notes.invalid/mcp"}}],
        "synthetic_integrations":{"tools":["notes"],"gateway":true}
    });
    let relay = integrations(home.path())?;
    let lease = relay.start_turn("openrouter", &config).await?;
    let (_adapter, dir) = prepare(home.path(), &lease, config)?;
    assert_eq!(read(&dir, "settings.json")?, json!({}));
    assert!(!dir.join("models.json").exists());
    let mcp = read(&dir, "mcp.json")?;
    assert_eq!(mcp["mcpServers"]["notes"]["exposure"], "deferred");
    Ok(())
}

#[test]
fn automatic_compaction_is_reported_once_after_the_turn_ends() -> Result<()> {
    let mut pi = Adapter::new("pi", json!({"thread_id":"first"}))?;
    let mut other = Adapter::new("pi", json!({"thread_id":"second"}))?;
    pi.begin("one");
    for reason in ["threshold", "overflow"] {
        let effects = pi.receive(json!({
            "type":"compaction_end","reason":reason,
            "result":{"summary":"earlier work","estimatedTokensAfter":90}
        }));
        assert!(effects.is_empty());
        assert!(!pi.take_pi_compaction());
    }
    pi.receive(json!({"type":"agent_end"}));
    assert!(!pi.take_pi_compaction());
    pi.receive(json!({"type":"agent_settled"}));
    assert_eq!(pi.take_pi_context(), None);
    pi.begin("two");
    assert!(!other.take_pi_compaction());
    assert!(pi.take_pi_compaction());
    assert!(!pi.take_pi_compaction());
    pi.receive(json!({"type":"agent_settled"}));
    assert!(!pi.take_pi_compaction());
    Ok(())
}

#[test]
fn an_empty_or_failed_automatic_result_does_not_mark_the_thread() -> Result<()> {
    let mut pi = Adapter::new("pi", json!({}))?;
    for mut end in [
        json!({"aborted":true}),
        json!({"errorMessage":"summary unavailable"}),
        json!({"result":{}}),
        json!({"result":false}),
        json!({"result":[]}),
        json!({"result":""}),
        json!({"result":0}),
    ] {
        pi.begin("one");
        end["type"] = json!("compaction_end");
        end["reason"] = json!("threshold");
        assert!(pi.receive(end).is_empty());
        assert!(pi.active());
        let settled = pi.receive(json!({"type":"agent_settled"}));
        assert!(matches!(&settled[0], Effect::Event(e) if e["status"] == "completed"));
        assert!(!pi.take_pi_compaction());
    }
    Ok(())
}

#[test]
fn manual_estimates_and_compaction_notices_are_consumed_independently() -> Result<()> {
    let mut pi = Adapter::new("pi", json!({}))?;
    pi.begin("/compact");
    pi.receive(json!({
        "type":"compaction_end","reason":"manual",
        "result":{"estimatedTokensAfter":" 42 ","usage":{"input":10,"output":2}}
    }));
    assert!(!pi.active());
    pi.begin("next");
    pi.receive(json!({"type":"agent_settled"}));
    assert!(pi.take_pi_compaction());
    assert!(!pi.take_pi_compaction());
    assert_eq!(pi.take_pi_context(), Some(42));
    assert_eq!(pi.take_pi_context(), None);
    pi.begin("/compact");
    pi.receive(json!({"type":"compaction_end","reason":"manual","result":{}}));
    pi.begin("next");
    pi.receive(json!({"type":"message_end","message":{
        "role":"assistant","usage":{"input":5,"output":3,"cacheRead":7}
    }}));
    assert_eq!(pi.take_pi_context(), None);
    pi.receive(json!({"type":"agent_settled"}));
    assert_eq!(pi.take_pi_context(), Some(15));
    assert!(pi.take_pi_compaction());
    pi.begin("/compact");
    let failed = pi.receive(json!({
        "type":"compaction_end","reason":"manual","errorMessage":"session too small"
    }));
    assert!(matches!(&failed[0], Effect::Event(e) if e["error"] == "session too small"));
    assert!(!pi.take_pi_compaction());
    Ok(())
}

#[test]
fn interruption_and_process_exit_preserve_a_completed_compaction() -> Result<()> {
    let mut pi = Adapter::new("pi", json!({}))?;
    for interrupted in [true, false] {
        pi.begin("one");
        pi.receive(json!({"type":"compaction_end","result":{"summary":"earlier work"}}));
        if interrupted {
            pi.interrupt();
            pi.receive(json!({"type":"agent_settled","aborted":true}));
        } else {
            pi.exit(1, "fixture stopped");
        }
        assert!(pi.take_pi_compaction());
        assert!(!pi.take_pi_compaction());
    }
    Ok(())
}
