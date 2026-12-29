//! The wire order is stable. A hub that rejects the entire list needs
//! the newest supported extension removed, independent of wire position.
use serde_json::Value;

#[derive(Clone, Copy)]
enum Gate {
    Base,
    ModelExit,
    BrowserExit,
    Logins,
    Claude,
    Plain,
    Screen,
    Browser,
    Linux,
    Inbox,
    Grants,
    Computer,
    Antigravity,
    Burst,
}
use Gate::*;

// Keep the two orders together. Lower rollback ranks go first.
const OFFERS: &[(&str, Gate, i8)] = &[
    ("task_lanes_v2", Base, 41),
    ("session_roots_v1", Base, 40),
    ("task_goals_v1", Base, 39),
    ("capacity_continue_v1", Base, 32),
    ("source_continue_v1", Base, 33),
    ("model_sign_out_v1", Logins, 36),
    ("model_remove_v1", Logins, 35),
    ("model_connect_v1", Logins, 34),
    ("claude_login_v1", Claude, 19),
    ("turns_at_once_v1", Base, 31),
    ("private_lanes_v1", Base, 30),
    ("model_subscriptions_v1", Base, 29),
    ("inbox_rewrites_v1", Inbox, 5),
    ("inbox_rewrites_v2", Inbox, 4),
    ("attempt_credentials_v1", Grants, 12),
    ("model_subscription_activation_v1", Base, 27),
    ("browser_exit_v1", BrowserExit, 28),
    ("threads_v1", Base, 26),
    ("harness_allocation_v1", Base, 25),
    ("make_page", Base, 24),
    ("fork_session_v1", Base, 22),
    ("fresh_session_v1", Base, 21),
    ("plan_switch_resume_v1", Base, 18),
    ("voice_sessions_v1", Base, 17),
    ("push_hints_v1", Base, 16),
    ("voice_session_resume_v1", Base, 15),
    ("voice_inputs_v1", Base, 14),
    ("relay_hints_v1", Base, 13),
    ("model_exit_v1", ModelExit, 11),
    ("antigravity_plan_v1", Antigravity, 10),
    ("model_exit_claude_v1", ModelExit, 9),
    ("model_exit_codex_v1", ModelExit, 8),
    ("burst_preparation_v1", Base, 7),
    ("antigravity_acp_v1", Antigravity, 6),
    ("compute_jobs_v1", Linux, 3),
    ("screen_v1", Screen, 38),
    ("browser_v1", Browser, 23),
    ("plan_usage_v1", Base, 20),
    ("computer_logins_v1", Computer, 37),
    ("compute_jobs_v2", Plain, 2),
    ("burst_lease_v1", Burst, 1),
];

pub(super) struct Enabled {
    pub browser_exit: bool,
    pub model_exit: bool,
    pub logins: bool,
    pub claude: bool,
    pub plain: bool,
    pub screen: bool,
    pub browser: bool,
    pub inbox: bool,
    pub grants: bool,
    pub antigravity: bool,
    pub computer: bool,
    pub burst: bool,
}

impl Enabled {
    pub fn advertised(&self) -> Vec<&'static str> {
        OFFERS
            .iter()
            .filter_map(|&(name, gate, _)| {
                match gate {
                    Base => true,
                    ModelExit => self.model_exit,
                    BrowserExit => self.browser_exit,
                    Linux => cfg!(target_os = "linux"),
                    Logins => self.logins,
                    Claude => self.claude,
                    Screen => self.screen,
                    Browser => self.browser,
                    Plain => cfg!(target_os = "linux") && self.plain,
                    Inbox => self.inbox,
                    Grants => self.grants,
                    Antigravity => self.antigravity,
                    Computer => self.computer,
                    Burst => self.burst,
                }
                .then_some(name)
            })
            .collect()
    }
}

pub(super) fn newest(sent: &Value) -> Option<&Value> {
    let sent = sent.as_array()?;
    OFFERS
        .iter()
        .filter_map(|&(name, _, rank)| sent.iter().find(|v| *v == name).map(|v| (rank, v)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, value)| value)
}

/// Share one config probe between login negotiation and the prompt names.
/// A fresh missing or malformed config never
/// grants a new profile selection. Reprobe on an SSE config hint.
#[derive(Default)]
pub(super) struct ComputerLogin {
    pub names: Value,
    pub fallback_models: Vec<Value>,
    pub login_holds: Vec<Value>,
    supported: bool,
    last: Option<tokio::time::Instant>,
}

impl ComputerLogin {
    pub fn refresh(&mut self) {
        self.last = None;
    }

    pub async fn allowed(&mut self, hub: &crate::hub::Hub, rows: &Value, pushed: bool) -> bool {
        let now = tokio::time::Instant::now();
        let period = std::time::Duration::from_secs(if pushed { 300 } else { 60 });
        if self
            .last
            .is_none_or(|last| now.duration_since(last) >= period)
        {
            let response = hub.get("config").await;
            if let Ok(config) = &response {
                // Project the public model metadata. The hub cannot add
                // fixture launch options or grant a local login.
                self.fallback_models = config["fallback_models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|row| row.is_object())
                    .map(|row| {
                        ["runtime", "harness", "model"]
                            .into_iter()
                            .filter_map(|key| {
                                Some((key.to_owned(), Value::from(row[key].as_str()?)))
                            })
                            .collect::<serde_json::Map<_, _>>()
                            .into()
                    })
                    .collect();
                self.login_holds = config["login_holds"].as_array().into_iter().flatten()
                    .filter(|row| row.is_object())
                    .map(|row| serde_json::json!({"runtime":row["runtime"].as_str(),"profile":row["profile"].as_str(),"until":row["until"].as_str()})).collect();
            }
            let config = response.unwrap_or_default();
            self.supported = config["computer_logins_v1"] == true;
            self.names = ["assistant_bot", "company_name", "app_name"]
                .into_iter()
                .filter_map(|field| {
                    let name = config[field].as_str()?.trim();
                    (!name.is_empty() && name.len() <= 200 && !name.chars().any(char::is_control))
                        .then(|| (field.to_owned(), Value::from(name)))
                })
                .collect::<serde_json::Map<_, _>>()
                .into();
            self.last = Some(now);
        }
        self.supported
            && rows
                .get("assignments")
                .unwrap_or(rows)
                .as_array()
                .is_some_and(|list| list.iter().all(|row| row["computer_logins_v1"] == true))
    }
}

/// Keep the final live entry per bot. Archived repositories must not
/// trigger checkout setup, readiness or background maintenance.
pub(super) fn candidates(mut response: Value) -> Value {
    let rows = if response.is_object() {
        &mut response["assignments"]
    } else {
        &mut response
    };
    if let Some(rows) = rows.as_array_mut() {
        let mut by_bot = std::collections::BTreeMap::new();
        for row in rows.drain(..) {
            if row["state"] != "archived"
                && let Some(name) = row["bot"].as_str()
            {
                by_bot.insert(name.to_owned(), row);
            }
        }
        rows.extend(by_bot.into_values());
    }
    response
}
