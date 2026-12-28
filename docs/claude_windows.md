# Claude quota windows

Assignment 151. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, `runner-rs/src/hosts/claude.rs`, with failure rules from `runner-rs/src/hosts/failure.rs`. One delegated agent read the pin and wrote this from about 17:45 to 17:52 UTC on 2026-12-28. Nothing here has been compiled, formatted or run. Hosted verification is pending.

[The window reader](../src/providers/claude/windows.rs) turns one quota record into `rate_limits` events. The [adapter](../src/providers/claude.rs) uses it for `rate_limit_event` frames and for replies the limit blocked.

## Behavior changed

- A model's own week (`seven_day_overage_included`) is now reported with `scope: "model"` and no window length. Previously it was dropped.
- Any other window name yields one row with no percentage and no length, as the pin does. Previously it was dropped.
- A share below 1 is capped at 99.99 percent. Previously 0.99996 became 100, which could hold a login until the wrong reset.
- An unusable share or null reset inside `unifiedWindows` falls back to the top-level value, for the named window only.
- A window's own status is reported. Previously only the event's status was.
- Reset times accept fractional and quoted epoch seconds.
- A structured refusal decides the failure class only when the result has no HTTP status. A notice in Claude's own words marks the turn limited but no longer rewrites the class, code or retry flag.
- A refusal without a status also outranks words such as "overloaded" or "run /login". A real quota hold can no longer be shortened to a brief capacity wait by its wording.
- On a reused process, a quota event sent before the prompt echo is read. Other output before the echo is still ignored.

The extra usage rule already matched the pin and is unchanged. It moved into the new module and now has tests for each paid form.

## Tests

All are in [tests/claude_windows.rs](../tests/claude_windows.rs). Pinned names are from the `claude.rs` test module unless marked.

| New test | Pinned tests |
| --- | --- |
| `both_plan_windows_report_their_own_share_reset_and_status` | `both_usage_windows_carry_their_percentage` |
| `unreadable_shares_are_unknown_and_unlisted_windows_are_left_out` | `both_usage_windows_carry_their_percentage`, `the_named_window_takes_the_events_own_utilization` |
| `outer_fields_fill_only_gaps_in_the_named_window` | `the_named_window_takes_the_events_own_utilization`, except its `plan_week` check |
| `a_model_week_is_marked_and_an_unknown_window_stays_unknown` | `a_models_own_week_carries_its_percentage_and_says_it_is_one_models` |
| `a_model_week_never_replaces_or_holds_the_plan_week` | `a_model_scoped_week_is_never_the_plans_week`, except its `plan_week` check. Uses the account registry instead |
| `an_almost_full_window_does_not_extend_the_hold_past_the_spent_one` | `a_window_just_short_of_full_is_never_read_as_spent` |
| `a_refused_window_holds_the_login_until_its_own_reset` | `a_refused_turns_event_gives_the_reset` |
| `only_a_refusal_extra_usage_does_not_cover_ends_the_turn` | `a_rejection_extra_usage_pays_for_is_no_limit`, `a_limit_paid_by_overage_keeps_the_turn_running` |
| `a_blocked_reply_reports_the_window_without_a_separate_event` | `a_reply_the_limit_blocked_marks_the_limit_and_its_reset_with_no_rate_limit_event` |
| `only_claudes_own_words_count_as_a_limit_notice` | `only_claudes_own_notice_is_a_limit`, `a_steer_after_a_limit_notice_waits_for_the_next_turn` |
| `a_reported_status_outranks_an_earlier_refusal` | No single pinned test. Follows the order of checks in `failure.rs`, function `claude` |
| `a_warm_turn_keeps_a_reading_sent_before_its_prompt_is_echoed` | No pinned test identified. Follows the read loop's handling before the echo |

Strict replay is unchanged. No fixture, normalization rule or expected event was edited. The pinned `claude/limit` and `claude/session-limit` snapshots cover one refused window each.

## Remaining gaps

- The pin's `plan_week` reads a week from a refresh command's output. This runner has no equivalent parser. Its synthetic refresh reads the recorded account window.
- The pin ignores a window reset more than eight days ahead when it holds a login. [The account registry](../src/accounts.rs) now applies that cap. The test `a_window_more_than_eight_days_away_cannot_hold_a_login` checks the boundary and one second beyond.
- A limit known only from Claude's words, with no structured refusal or status, still gets a code and retry flag from the shared [failure rules](../src/providers/failure.rs). The pin leaves both out.
- A frame with `api_error: "usage_limit_reached"` and no `error` always counts as a notice here. The pin also needs the synthetic model and limit wording.
- The pin also acts on an `init` sent before the echo. This adapter still ignores it.
- The tests drive the adapter and an in-memory registry. They start no process, so the 20 second wait after a refusal is covered only by the existing `rejection_is_bounded_and_an_interrupt_cancels_the_deadline` unit test.
- Model time, tokens and cost are unknown.
