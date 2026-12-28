//! The wire order is stable. A hub that rejects the entire list needs
//! the newest supported extension removed, independent of wire position.
use serde_json::Value;

#[derive(Clone, Copy)]
enum Gate {
    Base,
    Logins,
    Linux,
    Burst,
}
use Gate::*;

// Keep the two orders together. Lower rollback ranks go first.
const OFFERS: &[(&str, Gate, i8)] = &[
    ("task_lanes_v2", Base, 22),
    ("session_roots_v1", Base, 21),
    ("task_goals_v1", Base, 20),
    ("capacity_continue_v1", Base, 15),
    ("source_continue_v1", Base, 16),
    ("model_sign_out_v1", Logins, 19),
    ("model_remove_v1", Logins, 18),
    ("model_connect_v1", Logins, 17),
    ("turns_at_once_v1", Base, 14),
    ("private_lanes_v1", Base, 13),
    ("model_subscriptions_v1", Base, 12),
    ("model_subscription_activation_v1", Base, 11),
    ("threads_v1", Base, 10),
    ("harness_allocation_v1", Base, 9),
    ("make_page", Base, 8),
    ("fork_session_v1", Base, 7),
    ("fresh_session_v1", Base, 6),
    ("voice_sessions_v1", Base, 4),
    ("push_hints_v1", Base, 3),
    ("voice_inputs_v1", Base, 2),
    ("relay_hints_v1", Base, 1),
    ("compute_jobs_v1", Linux, 0),
    ("plan_usage_v1", Base, 5),
    ("burst_lease_v1", Burst, -1),
];

pub(super) fn advertised(logins: bool, burst: bool) -> Vec<&'static str> {
    OFFERS
        .iter()
        .filter_map(|&(name, gate, _)| {
            match gate {
                Base => true,
                Linux => cfg!(target_os = "linux"),
                Logins => logins,
                Burst => burst,
            }
            .then_some(name)
        })
        .collect()
}

pub(super) fn newest(sent: &Value) -> Option<&Value> {
    let sent = sent.as_array()?;
    OFFERS
        .iter()
        .filter_map(|&(name, _, rank)| sent.iter().find(|v| *v == name).map(|v| (rank, v)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, value)| value)
}
