//! Quota readings carried by a rate limit event or by a reply the limit blocked.
//! Claude may repeat a window in two places and may omit either copy, so every
//! figure is checked before it can stand for a plan's usage.
use super::{Value, json, string};

/// Windows that belong to the whole plan, in the order they are reported.
const PLAN: [(&str, u32); 2] = [("five_hour", 5 * 60), ("seven_day", 7 * 24 * 60)];
/// One model's weekly allowance. It has no plan-wide length to report.
const MODEL_WEEK: &str = "seven_day_overage_included";

/// Extra usage that is available or in use pays for the request, so the model
/// keeps working even though the included quota was refused.
pub(super) fn exhausted(info: &Value) -> bool {
    let paid = info["isUsingOverage"] == true
        || info["overageInUse"] == true
        || matches!(
            string(&info["overageStatus"]),
            "allowed" | "allowed_warning"
        );
    info["status"] == "rejected" && !paid
}

/// Turn a 0 to 1 share into a percentage with two decimals. Anything else is
/// unknown. A window with room left never rounds up to a spent one.
fn percent(share: &Value) -> Option<f64> {
    let share = share.as_f64().filter(|n| (0.0..=1.0).contains(n))?;
    let rounded = (share * 10_000.0).round() / 100.0;
    Some(if share < 1.0 {
        rounded.min(99.99)
    } else {
        rounded
    })
}

/// Reset times can be whole or fractional epoch seconds, sometimes quoted.
fn reset(at: &Value) -> Option<String> {
    let seconds = match at {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())?;
    chrono::DateTime::from_timestamp(seconds.floor() as i64, 0).map(|t| t.to_rfc3339())
}

pub(super) fn readings(info: &Value) -> Vec<Value> {
    if !info.is_object() {
        return vec![];
    }
    let named = string(&info["rateLimitType"]);
    let mut rows = Vec::with_capacity(PLAN.len());
    let mut named_seen = false;
    for (name, minutes) in PLAN {
        let window = &info["unifiedWindows"][name];
        if !window.is_object() {
            continue;
        }
        // Top-level fields describe the named window alone. They only fill
        // what its own entry leaves out, never the other window's gaps.
        let outer = if name == named { info } else { &Value::Null };
        named_seen |= name == named;
        let at = if window["resetsAt"].is_null() {
            &outer["resetsAt"]
        } else {
            &window["resetsAt"]
        };
        let status = if window["status"].is_string() {
            &window["status"]
        } else {
            &outer["status"]
        };
        rows.push(json!({
            "used_percent": percent(&window["utilization"]).or_else(|| percent(&outer["utilization"])),
            "window_minutes": minutes,
            "resets_at": reset(at),
            "status": status
        }));
    }
    if !named_seen {
        let minutes = PLAN.iter().find(|(name, _)| *name == named).map(|w| w.1);
        let model = named == MODEL_WEEK;
        // The share of a window we cannot identify means nothing to a reader.
        let used = percent(&info["utilization"]).filter(|_| model || minutes.is_some());
        let mut row = json!({"used_percent":used,"window_minutes":minutes,
            "resets_at":reset(&info["resetsAt"]),"status":info["status"]});
        if model {
            row["scope"] = json!("model");
        }
        rows.push(row);
    }
    rows
}
