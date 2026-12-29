//! Rollbacks belong to a single runner and expire on its monotonic clock.
use crate::hub::{Heartbeat, Refusal};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

/// A supervisor restart request survives a missing field on a later beat.
/// Only the advertised RFC 3339 timestamp uses wall time.
#[derive(Default)]
pub(super) struct Restart {
    request: Option<(Instant, String)>,
    modern: bool,
}

impl Restart {
    pub fn configure(&mut self, features: &Value) {
        self.modern = features["runner_drain"] == true;
    }

    pub fn request(&mut self) {
        self.request.get_or_insert_with(|| {
            (
                Instant::now(),
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            )
        });
    }

    pub fn pending(&self) -> bool {
        self.request.is_some()
    }

    pub fn draining(&self) -> bool {
        self.pending() && self.modern
    }

    pub fn blocks_claims(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|(at, _)| self.modern || at.elapsed() >= Duration::from_secs(1200))
    }

    pub fn describe(&self, body: &mut Value) {
        if let Some((_, since)) = &self.request {
            body["restart"] = json!({"since":since});
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Capability(String),
    Root(&'static str),
    Readiness(&'static str),
    Runtime(&'static [&'static str]),
    Profile(&'static str),
    Worktree(&'static str),
}
const ROOT: &[&str] = &[
    "worktrees",
    "profiles",
    "repositories",
    "restart",
    "device_id",
    "kept_sessions",
    "release",
    "kind",
    "commit",
    "entry",
    "update",
    "compute_running",
    "mail_agent_instructions",
];
const READINESS: &[&str] = &[
    "harnesses",
    "isolated",
    "screen",
    "compute",
    "worktree_recovery",
    "worktree_waits",
    "worktrees",
    "browser",
    "relationship_lanes",
    "session_worktrees",
    "disk_cleanup",
];
const PROFILE: &[&str] = &["account", "five_hour", "weekly", "model_weekly"];
// The computer's own login. Usage windows share one hold, separate from the key.
const OWN_USAGE: &[&str] = &["weekly", "five_hour"];
const OWN_KEY: &[&str] = &["key"];

fn runtimes(row: &mut Value) -> impl Iterator<Item = &mut Value> {
    row["runtimes"]
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
}

fn remove(row: &mut Value, field: &str) -> bool {
    row.as_object_mut()
        .is_some_and(|m| m.remove(field).is_some())
}

impl Part {
    fn omit(&self, body: &mut Value) -> bool {
        match self {
            Self::Capability(name) => {
                let Some(caps) = body["capabilities"].as_array_mut() else {
                    return false;
                };
                let before = caps.len();
                caps.retain(|c| c != name.as_str());
                caps.len() != before
            }
            Self::Root(field) => remove(body, field),
            Self::Worktree(field) => {
                let mut changed = false;
                if let Some(rows) = body.get_mut("worktrees").and_then(Value::as_array_mut) {
                    for row in rows {
                        changed |= remove(row, field);
                    }
                }
                changed
            }
            Self::Readiness(field) => remove(&mut body["readiness"], field),
            Self::Runtime(fields) => {
                let mut changed = false;
                for row in runtimes(&mut body["readiness"]) {
                    for field in *fields {
                        changed |= remove(row, field);
                    }
                }
                changed
            }
            Self::Profile(field) => {
                let mut changed = false;
                for row in body
                    .get_mut("profiles")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                    .flat_map(runtimes)
                {
                    changed |= remove(row, field);
                }
                changed
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Negotiation {
    omit_until: BTreeMap<Part, Instant>,
    accounts: bool,
    source: bool,
    models: bool,
    origins: bool,
    attempts: bool,
}

fn filter(body: &mut Value, fields: &[&str]) -> bool {
    let mut changed = false;
    for row in runtimes(&mut body["readiness"]) {
        for field in fields {
            changed |= remove(row, field);
        }
    }
    for field in PROFILE {
        if fields.contains(field) && *field != "weekly" {
            changed |= Part::Profile(field).omit(body);
        }
    }
    changed
}

impl Negotiation {
    pub(super) fn accepted(&mut self, answer: &Heartbeat) {
        self.accounts = answer.subscription_accounts == Some(true);
        self.source = answer.runtime_credential_source == Some(true);
        self.models = answer.subscription_usage_models == Some(true);
        self.origins = answer.subscription_usage_sources == Some(true);
        self.attempts = self.origins && answer.subscription_usage_attempts == Some(true);
    }

    fn trim_usage(&self, runtime: &mut Value) {
        for key in ["five_hour", "weekly", "model_weekly"] {
            let Some(window) = runtime.get_mut(key) else {
                continue;
            };
            if !self.origins {
                remove(window, "origin");
                remove(window, "subscription_id");
            }
            if !self.attempts {
                remove(window, "attempt_id");
            }
        }
    }

    pub(super) fn prepare(&mut self, body: &mut Value) {
        let now = Instant::now();
        self.omit_until.retain(|part, end| {
            if now >= *end {
                return false;
            }
            part.omit(body);
            true
        });
        if !self.accounts {
            filter(body, &["account", "five_hour", "weekly"]);
        }
        if !self.source {
            filter(body, &["credential_source"]);
        }
        if !self.models {
            filter(body, &["model_weekly"]);
        }
        for runtime in runtimes(&mut body["readiness"]) {
            self.trim_usage(runtime);
        }
        for runtime in body
            .get_mut("profiles")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .flat_map(runtimes)
        {
            self.trim_usage(runtime);
        }
    }

    fn hold(&mut self, body: &mut Value, part: Part) -> bool {
        if !part.omit(body) {
            return false;
        }
        self.omit_until
            .insert(part, Instant::now() + Duration::from_secs(600));
        true
    }

    pub(super) fn adapt(&mut self, body: &mut Value, refusal: &Refusal) -> bool {
        if refusal.status == 413 {
            for field in ["agent_instructions", "mail_agent_instructions"] {
                if let Some(files) = body
                    .get_mut(field)
                    .and_then(Value::as_object_mut)
                    .filter(|m| !m.is_empty())
                {
                    let n = if field == "agent_instructions" {
                        files.len() / 2
                    } else {
                        0
                    };
                    *files = std::mem::take(files).into_iter().take(n).collect();
                    return true;
                }
            }
            return false;
        }
        if refusal.status != 422 {
            return false;
        }
        // Resolve every positional rejection against the original array before
        // removing anything. Later positions would otherwise move underneath us.
        let mut parts = Vec::new();
        let mut capacity = false;
        let mut list_refusal = false;
        for item in refusal.detail.split(';').map(str::trim) {
            let path = item.split([':', ' ']).next().unwrap_or_default();
            let path = path.strip_prefix("body.").unwrap_or(path);
            let mut keys = path.split(['.', '[', ']']).filter(|s| !s.is_empty());
            let Some(first) = keys.next() else { continue };
            match first {
                "capacity" => capacity = true,
                "capabilities" => {
                    let caps = &body["capabilities"];
                    let name = match keys.next() {
                        Some(index)
                            if index.bytes().all(|b| b.is_ascii_digit())
                                && keys.next().is_none() =>
                        {
                            index.parse::<usize>().ok().and_then(|i| caps.get(i))
                        }
                        None => None,
                        _ => continue,
                    };
                    list_refusal |= name.is_none();
                    if let Some(name) = name.and_then(Value::as_str) {
                        parts.push(Part::Capability(name.into()));
                    }
                }
                "worktrees" if path != "worktrees" => {
                    if item.to_ascii_lowercase().contains("extra") {
                        for field in ["record_updated", "backed_up", "backup_error"] {
                            if keys.clone().any(|k| k == field) {
                                parts.push(Part::Worktree(field));
                            }
                        }
                    }
                }
                "profiles" if path != "profiles" => {
                    // A model's own week follows the hub's advertised support,
                    // handled below, and never takes the plan's week with it.
                    if let Some(field) = keys.find(|k| PROFILE.contains(k))
                        && field != "model_weekly"
                        && let Some(&name) = PROFILE.iter().find(|&&p| p == field)
                    {
                        parts.push(Part::Profile(name));
                    }
                }
                "readiness" => {
                    let extra = item.to_ascii_lowercase().contains("extra");
                    let mut field = keys.next();
                    // Hubs that also take the older map of booleans name the
                    // matched form first. Errors about that map start with
                    // `dict` and say nothing about a structured field.
                    if field == Some("StructuredReadiness") {
                        field = keys.next();
                    }
                    if field == Some("runtimes") {
                        match keys.nth(1) {
                            Some("weekly" | "five_hour") if extra => {
                                parts.push(Part::Runtime(OWN_USAGE));
                            }
                            Some("key") if extra => parts.push(Part::Runtime(OWN_KEY)),
                            _ => (),
                        }
                    } else if let Some(&name) = READINESS.iter().find(|&&p| Some(p) == field)
                        && (extra || keys.next().is_none())
                    {
                        parts.push(Part::Readiness(name));
                    }
                }
                _ => {
                    if let Some(&field) = ROOT.iter().find(|&&p| p == first) {
                        parts.push(Part::Root(field));
                    }
                    if let Some(&field) = READINESS.iter().find(|&&p| p == first) {
                        parts.push(Part::Readiness(field));
                    }
                    if body["capabilities"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|c| c == first))
                    {
                        parts.push(Part::Capability(first.into()));
                    }
                }
            }
        }
        // A server can return several unrelated validation errors at once.
        // Resolve a whole set of indexed capabilities in one pass, then only
        // one optional field per response. A capacity clamp is per offer.
        let mut changed = false;
        for part in &parts {
            if matches!(part, Part::Capability(_)) {
                changed |= self.hold(body, part.clone());
            }
        }
        if changed {
            return true;
        }
        for field in ["weekly", "record_updated", "backed_up", "backup_error"] {
            for part in &parts {
                if matches!(part, Part::Worktree(f) | Part::Profile(f) if *f == field)
                    && self.hold(body, part.clone())
                {
                    return true;
                }
            }
        }
        if list_refusal
            && let Some(name) = super::offers::newest(&body["capabilities"])
                .and_then(Value::as_str)
                .map(str::to_owned)
            && self.hold(body, Part::Capability(name))
        {
            return true;
        }
        for part in &parts {
            if matches!(part, Part::Root(_) | Part::Profile(_)) && self.hold(body, part.clone()) {
                return true;
            }
        }
        if capacity && body["capacity"].as_u64().unwrap_or(0) > 32 {
            body["capacity"] = json!(32);
            return true;
        }
        // Not a timed hold. The next answer decides whether to send them again.
        if refusal.detail.contains("model_weekly") && filter(body, &["model_weekly"]) {
            self.models = false;
            return true;
        }
        for fields in [OWN_USAGE, OWN_KEY] {
            let part = Part::Runtime(fields);
            if parts.contains(&part) && self.hold(body, part) {
                return true;
            }
        }
        for part in parts {
            if matches!(part, Part::Readiness(_)) && self.hold(body, part) {
                return true;
            }
        }
        if refusal.detail.to_ascii_lowercase().contains("extra") && !refusal.detail.contains('.') {
            for &field in ROOT {
                if self.hold(body, Part::Root(field)) {
                    return true;
                }
            }
        }
        if filter(body, &["credential_source"]) {
            self.source = false;
            return true;
        }
        if filter(body, &["account", "five_hour", "weekly"]) {
            self.accounts = false;
            return true;
        }
        false
    }
}

/// Separate the account registry's nested views into the two wire reports.
pub(super) fn profiles(rows: &mut Value, names: impl Iterator<Item = String>) -> Value {
    let mut result = Vec::new();
    for name in names.take(100) {
        let mut states = json!({});
        for key in ["claude", "codex"] {
            let detail = &rows[key]["profiles"][&name];
            let signed = match detail["authenticated"].as_str() {
                Some("ready") => Some(true),
                Some("missing" | "failed" | "rejected") => Some(false),
                _ => None,
            };
            let mut state = json!({"signed_in":signed});
            if signed == Some(true) {
                for field in PROFILE {
                    if let Some(value) = detail.get(*field) {
                        state[*field] = value.clone();
                    }
                }
            }
            states[key] = state;
        }
        result.push(json!({"name":name,"runtimes":states}));
    }
    for row in rows
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        remove(row, "profiles");
        remove(row, "key_source");
        remove(row, "limited_until");
    }
    Value::Array(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(detail: &str) -> Refusal {
        Refusal::parse(422, json!({"detail":detail}))
    }
    fn offer() -> Value {
        json!({"capacity":80,"capabilities":["old","new","extra","recent"],
            "profiles":[{"name":"lab","runtimes":{"claude":{"signed_in":true,"account":{"kind":"test"},"five_hour":{},"weekly":{}}}}],
            "readiness":{"isolated":false,"compute":{},"runtimes":{"codex":{"credential_source":"computer","account":{},"five_hour":{},"weekly":{},"model_weekly":{}}}},
            "agent_instructions":{"a":"A","b":"B","c":"C","d":"D"},"mail_agent_instructions":{"a":"A"}})
    }
    #[tokio::test(start_paused = true)]
    async fn repeated_restart_requests_cannot_extend_the_old_hub_claim_window() {
        let mut restart = Restart::default();
        assert!(!restart.blocks_claims());
        restart.request();
        assert!(!restart.blocks_claims());
        tokio::time::advance(Duration::from_secs(1199)).await;
        restart.request();
        assert!(!restart.blocks_claims());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(restart.blocks_claims());
        assert!(!restart.draining());

        let mut immediate = Restart::default();
        immediate.configure(&json!({"runner_drain":true}));
        assert!(!immediate.blocks_claims());
        immediate.request();
        assert!(immediate.blocks_claims() && immediate.draining());
    }

    #[tokio::test(start_paused = true)]
    async fn restart_timestamp_survives_heartbeat_rollback() {
        let mut restart = Restart::default();
        let mut negotiation = Negotiation::default();
        let mut baseline = offer();
        negotiation.prepare(&mut baseline);
        let mut body = offer();
        restart.describe(&mut body);
        assert!(body.get("restart").is_none());
        restart.request();
        restart.describe(&mut body);
        let stamp = body["restart"].clone();
        chrono::DateTime::parse_from_rfc3339(stamp["since"].as_str().unwrap()).unwrap();
        negotiation.prepare(&mut body);
        assert!(negotiation.adapt(
            &mut body,
            &refused("body.restart: Extra inputs are not permitted")
        ));
        assert_eq!(body, baseline);
        restart.request();
        restart.describe(&mut body);
        negotiation.prepare(&mut body);
        assert_eq!(body, baseline);
        tokio::time::advance(Duration::from_secs(600)).await;
        restart.describe(&mut body);
        negotiation.prepare(&mut body);
        assert_eq!(body["restart"], stamp);
    }

    #[tokio::test(start_paused = true)]
    async fn indexed_refusals_keep_the_other_features_until_reprobe() {
        let mut negotiation = Negotiation::default();
        let mut body = offer();
        negotiation.prepare(&mut body);
        assert!(negotiation.adapt(&mut body,&refused("body.capabilities.1: invalid; capabilities[3]: invalid; body.readiness.isolated: extra")));
        assert_eq!(body["capabilities"], json!(["old", "extra"]));
        assert_eq!(body["readiness"]["isolated"], false);
        assert!(negotiation.adapt(&mut body, &refused("body.readiness.isolated: extra")));
        assert!(body["readiness"].get("isolated").is_none());
        assert!(body["readiness"].get("compute").is_some());
        tokio::time::advance(Duration::from_secs(599)).await;
        let mut second = offer();
        negotiation.prepare(&mut second);
        assert_eq!(body, second);
        assert!(!negotiation.adapt(
            &mut second,
            &refused("body.readiness.bots.capabilities.0: invalid")
        ));
        assert!(!negotiation.adapt(
            &mut second,
            &refused("body.readiness.compute.capacity: too large")
        ));
        assert!(negotiation.adapt(&mut second, &refused("body.capacity: too large")));
        assert_eq!(second["capacity"], 32);
        tokio::time::advance(Duration::from_secs(1)).await;
        let mut third = offer();
        negotiation.prepare(&mut third);
        assert_eq!(third["capabilities"], offer()["capabilities"]);
        assert_eq!(third["readiness"]["isolated"], false);
    }
    #[tokio::test(start_paused = true)]
    async fn backup_stamp_and_capability_holds_expire_independently() {
        let mut original = offer();
        original["worktrees"] = json!([
            {"link_id":"one","record_updated":"a","backed_up":"b","backup_error":"past"},
            {"link_id":"two","backed_up":"c"}
        ]);
        let mut policy = Negotiation::default();
        let mut body = original.clone();
        assert!(policy.adapt(&mut body,&refused("body.capacity: too high; body.worktrees.0.backed_up: extra; body.capabilities.0: unknown; body.capabilities[2]: unknown")));
        assert_eq!(body["worktrees"], original["worktrees"]);
        assert_eq!(body["capacity"], 80);
        assert_eq!(body["capabilities"], json!(["new", "recent"]));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(policy.adapt(
            &mut body,
            &refused("body.capacity: too high; body.worktrees.0.backed_up: extra")
        ));
        assert_eq!(
            body["worktrees"],
            json!([
                {"link_id":"one","record_updated":"a","backup_error":"past"},
                {"link_id":"two"}
            ])
        );
        assert_eq!(body["capacity"], 80);
        tokio::time::advance(Duration::from_secs(599)).await;
        let mut fresh = original.clone();
        policy.prepare(&mut fresh);
        assert_eq!(fresh["capabilities"], original["capabilities"]);
        assert_eq!(fresh["worktrees"], body["worktrees"]);
        tokio::time::advance(Duration::from_secs(1)).await;
        policy.prepare(&mut original);
        assert_eq!(original["worktrees"][1]["backed_up"], "c");
    }
    #[test]
    fn profile_account_and_source_fields_follow_the_last_answer() {
        let mut negotiation = Negotiation::default();
        let mut body = offer();
        negotiation.prepare(&mut body);
        assert_eq!(body["readiness"]["runtimes"]["codex"], json!({}));
        assert_eq!(
            body["profiles"][0]["runtimes"]["claude"],
            json!({"signed_in":true,"weekly":{}})
        );
        negotiation.accepted(&Heartbeat {
            subscription_accounts: Some(true),
            runtime_credential_source: Some(true),
            subscription_usage_models: Some(true),
            ..Default::default()
        });
        let mut body = offer();
        negotiation.prepare(&mut body);
        assert_eq!(body, offer());
        assert!(negotiation.adapt(
            &mut body,
            &refused("body.profiles.0.runtimes.claude.five_hour: extra")
        ));
        let row = &body["profiles"][0]["runtimes"]["claude"];
        assert!(row.get("five_hour").is_none());
        assert_eq!(row["signed_in"], true);
        assert!(row["account"].is_object());
        assert!(body["readiness"]["runtimes"]["codex"]["five_hour"].is_object());
        negotiation.accepted(&Heartbeat::default());
        let mut next = offer();
        negotiation.prepare(&mut next);
        assert_eq!(next["readiness"]["runtimes"]["codex"], json!({}));
    }
    fn supported() -> Heartbeat {
        Heartbeat {
            subscription_accounts: Some(true),
            subscription_usage_models: Some(true),
            ..Default::default()
        }
    }
    fn reported() -> Value {
        let own = json!({"installed":true,"key":{"name":"KEY","source":"computer"},
            "account":{"email":"ops@example.test"},"five_hour":{"used_percent":53},
            "weekly":{"used_percent":17},"model_weekly":{"used_percent":71}});
        let named = json!({"signed_in":true,"account":{"plan":"pro"},"five_hour":{"used_percent":9},
            "weekly":{"used_percent":3},"model_weekly":{"used_percent":80}});
        json!({"readiness":{"browser":{"chrome":true},"isolated":true,"runtimes":{"claude":own}},
            "profiles":[{"name":"lab","runtimes":{"codex":named}}]})
    }
    #[test]
    fn a_model_week_refusal_spares_both_plan_weeks_and_waits_for_support() {
        for path in [
            "body.profiles.0.runtimes.codex.model_weekly",
            "body.readiness.StructuredReadiness.runtimes.claude.model_weekly",
        ] {
            let mut policy = Negotiation::default();
            policy.accepted(&supported());
            let mut body = reported();
            policy.prepare(&mut body);
            assert_eq!(body, reported());
            let refusal = refused(&format!("{path}: Extra inputs are not permitted"));
            assert!(policy.adapt(&mut body, &refusal));
            let mut expected = reported();
            assert!(filter(&mut expected, &["model_weekly"]));
            assert_eq!(body, expected);
            assert_eq!(
                expected["profiles"][0]["runtimes"]["codex"]["weekly"]["used_percent"],
                3
            );
            assert_eq!(
                expected["readiness"]["runtimes"]["claude"]["weekly"]["used_percent"],
                17
            );
            let mut next = reported();
            policy.prepare(&mut next);
            assert_eq!(next, expected);
            policy.accepted(&supported());
            let mut next = reported();
            policy.prepare(&mut next);
            assert_eq!(next, reported());
        }
    }
    #[test]
    fn an_unlocated_refusal_takes_accounts_but_not_a_named_plan_week() {
        let mut policy = Negotiation::default();
        policy.accepted(&supported());
        let mut body = reported();
        policy.prepare(&mut body);
        let refusal = refused(
            "body.readiness.dict[constrained-str,bool].runtimes: Input should be a valid boolean",
        );
        assert!(policy.adapt(&mut body, &refusal));
        assert_eq!(
            body["readiness"]["runtimes"]["claude"],
            json!({"installed":true,"key":{"name":"KEY","source":"computer"},
                "model_weekly":{"used_percent":71}})
        );
        assert_eq!(
            body["profiles"][0]["runtimes"]["codex"],
            json!({"signed_in":true,"weekly":{"used_percent":3},
                "model_weekly":{"used_percent":80}})
        );
        assert!(!policy.adapt(&mut body, &refusal));
    }
    #[tokio::test(start_paused = true)]
    async fn structured_readiness_holds_are_narrow_and_expire() {
        let mut policy = Negotiation::default();
        policy.accepted(&supported());
        let mut body = reported();
        let mut expected = reported();
        for (field, own, gone) in [
            ("browser", false, &["browser"][..]),
            (
                "runtimes.claude.five_hour",
                true,
                &["weekly", "five_hour"][..],
            ),
            ("runtimes.claude.key", true, &["key"][..]),
        ] {
            let refusal = refused(&format!(
                "body.readiness.StructuredReadiness.{field}: Extra inputs are not permitted; \
                 body.readiness.dict[constrained-str,bool].isolated: Input should be a valid boolean"
            ));
            assert!(policy.adapt(&mut body, &refusal), "{field}");
            let row = if own {
                &mut expected["readiness"]["runtimes"]["claude"]
            } else {
                &mut expected["readiness"]
            };
            for name in gone {
                assert!(remove(row, name));
            }
            assert_eq!(body, expected, "{field}");
        }
        tokio::time::advance(Duration::from_secs(599)).await;
        let mut held = reported();
        policy.prepare(&mut held);
        assert_eq!(held, expected);
        tokio::time::advance(Duration::from_secs(1)).await;
        let mut fresh = reported();
        policy.prepare(&mut fresh);
        assert_eq!(fresh, reported());
    }
    #[test]
    fn instructions_shrink_in_halves_then_drop_mail_then_fail() {
        let mut negotiation = Negotiation::default();
        let mut body = offer();
        let refusal = Refusal::parse(413, Value::Null);
        for count in [2, 1, 0] {
            assert!(negotiation.adapt(&mut body, &refusal));
            assert_eq!(body["agent_instructions"].as_object().unwrap().len(), count);
            assert_eq!(body["mail_agent_instructions"]["a"], "A");
        }
        assert!(negotiation.adapt(&mut body, &refusal));
        assert_eq!(body["mail_agent_instructions"], json!({}));
        assert!(!negotiation.adapt(&mut body, &refusal));
    }
    #[test]
    fn attempt_usage_requires_explicit_support_for_both_sources_and_attempts() {
        let mut negotiation = Negotiation::default();
        for (sources, attempts) in [(true, true), (false, true), (true, false), (false, false)] {
            negotiation.accepted(&Heartbeat {
                subscription_accounts: Some(true),
                subscription_usage_sources: Some(sources),
                subscription_usage_attempts: Some(attempts),
                ..Default::default()
            });
            let mut body = offer();
            let window = json!({"used_percent":15,"origin":"subscription","subscription_id":"s","attempt_id":"a"});
            body["profiles"][0]["runtimes"]["claude"]["weekly"] = window.clone();
            body["readiness"]["runtimes"]["codex"]["five_hour"] = window;
            negotiation.prepare(&mut body);
            for sample in [
                &body["profiles"][0]["runtimes"]["claude"]["weekly"],
                &body["readiness"]["runtimes"]["codex"]["five_hour"],
            ] {
                assert_eq!(sample["used_percent"], 15);
                assert_eq!(sample.get("origin").is_some(), sources);
                assert_eq!(sample.get("subscription_id").is_some(), sources);
                assert_eq!(sample.get("attempt_id").is_some(), sources && attempts);
            }
        }
    }

    #[test]
    fn registry_projects_separate_profile_rows_without_leaking_nested_metadata() {
        let mut rows = json!({"claude":{"profiles":{"a":{"authenticated":"ready","weekly":{"used_percent":8},"private":"discard"}}},
            "codex":{"profiles":{"a":{"authenticated":"rejected","account":{"kind":"old"}}}}});
        let report = profiles(&mut rows, std::iter::once("a".into()));
        assert_eq!(rows, json!({"codex":{},"claude":{}}));
        assert_eq!(
            report,
            json!([{"name":"a","runtimes":{"claude":{"signed_in":true,"weekly":{"used_percent":8}},"codex":{"signed_in":false}}}])
        );
    }
}
