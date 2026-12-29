//! What a finished provider hop leaves behind: whether another provider may
//! take the turn, and what happens when this computer cannot save a session.
//! The caller writes any diagnostic these functions return.
use super::super::{Report, Store, Value, continuity};
use anyhow::Result;

const FINISHED: &str = "The turn finished, but its session could not be saved on this computer. Check the runner state before continuing.";
const UNSAVED: &str =
    "This session could not be saved on this computer. The next turn may not have its latest work.";
const SIDE: &str = "The fallback session could not be saved on this computer. The next fallback turn may start a new one.";
const CONFIRMED: &str = "The new session could not be saved on this computer yet. The runner will try again when the turn ends.";

/// A tool may have changed something, so its turn never moves. Text alone may
/// be the provider's own quota notice. A busy model is different: once it has
/// answered, only its own thread can continue. `reserved` means this hop's
/// thread was already offered to a later attempt of the same job.
pub(in crate::turn) fn may_move(attempt: &Value, report: &Report, reserved: bool) -> bool {
    let answered = report.spoke || !report.text.is_empty() || !report.partial.is_empty();
    !reserved
        && continuity::may_fallback(
            attempt,
            report.limit,
            report.used_tool,
            report.busy.is_some() && answered,
        )
}

/// Save a provider's first confirmed session while its turn is running. The
/// save at the end of the turn covers a failure here.
pub(in crate::turn) fn confirm(
    first: continuity::FirstSession,
    store: &Store,
    id: &str,
    thread: &str,
) -> Option<&'static str> {
    first.remember(store, id, thread).err().map(|_| CONFIRMED)
}

/// Stage the session for settlement. A failed save returns a diagnostic
/// instead of discarding or repeating the provider's work. The caller must
/// then make no promise to continue this thread and must not keep its process.
pub(in crate::turn) fn save(
    plan: &mut continuity::Plan,
    thread: Option<&str>,
    report: &Report,
    broken: bool,
    goal: Option<String>,
) -> Result<Option<&'static str>> {
    let staged = if broken {
        plan.stage_broken_acp()
    } else {
        plan.stage_with_drain(thread, report.outcome, &report.error, goal)
    };
    let Err(error) = staged else {
        return Ok(None);
    };
    if plan.is_side() {
        return Ok(Some(SIDE));
    }
    match report.outcome {
        "completed" => Ok(Some(FINISHED)),
        // An interrupted primary may be handed back as resumable. That
        // would be false without its saved session.
        "interrupted" => Err(error),
        _ => Ok(Some(UNSAVED)),
    }
}

/// A side session that starts again is still a side session. Why the last one
/// was lost says nothing about the primary conversation.
pub(in crate::turn) fn describe(plan: &continuity::Plan, compacted: bool) -> Value {
    let mut session = plan.session(compacted);
    if plan.is_side() && matches!(session["why"].as_str(), Some("not_found" | "resume_failed")) {
        session["why"] = "fallback_side".into();
        session["detail"] = Value::Null;
    }
    session
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_tools_reservations_and_busy_answers_keep_a_limited_turn() {
        let attempt = json!({"config":{"fallback":{"harness":"claude","model":"side"}}});
        let limited = || Report {
            outcome: "failed",
            limit: true,
            ..Default::default()
        };
        assert!(may_move(&attempt, &limited(), false));
        assert!(!may_move(&attempt, &limited(), true));

        let mut notice = limited();
        notice.spoke = true;
        notice.text = "Usage limit reached".into();
        assert!(may_move(&attempt, &notice, false));
        notice.busy = Some(json!({"capacity":true}));
        assert!(!may_move(&attempt, &notice, false));

        // A tool clears earlier text, but its own flag remains.
        let mut acted = limited();
        acted.used_tool = true;
        assert!(!may_move(&attempt, &acted, false));

        let mut other = limited();
        other.limit = false;
        assert!(!may_move(&attempt, &other, false));
        let continuing = json!({"continue_thread":"saved","config":attempt["config"]});
        assert!(!may_move(&continuing, &limited(), false));
    }

    #[test]
    fn only_an_interrupted_primary_treats_a_failed_save_as_fatal() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store(temp.path().to_owned());
        continuity::database(&store)?.execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF proposal ON bindings
               WHEN NEW.proposal IS NOT NULL
               BEGIN SELECT RAISE(FAIL, 'synthetic save failure'); END;",
        )?;
        for (id, secondary, outcome, expected) in [
            ("finished", false, "completed", Some(FINISHED)),
            ("failed", false, "failed", Some(UNSAVED)),
            ("stopped", false, "interrupted", None),
            ("side", true, "completed", Some(SIDE)),
            ("side-stopped", true, "interrupted", Some(SIDE)),
        ] {
            let turn = json!({"id":id,"bot":"test","task":{"id":id},"message":{"id":id},
                "config":{"runtime":"codex","model":"synthetic"}});
            let mut settings = turn["config"].clone();
            let mut plan = continuity::Plan::open(&store, &turn, &mut settings, secondary)?;
            let report = Report {
                outcome,
                ..Default::default()
            };
            let saved = save(&mut plan, Some("thread"), &report, false, None);
            assert_eq!(saved.is_err(), expected.is_none(), "{id}");
            assert_eq!(saved.ok().flatten(), expected, "{id}");
        }
        Ok(())
    }
}
