# Codex plan readings across turns

Assignment 109 ran from approximately 15:54 to 15:59 UTC on 2026-12-28. One delegated agent worked on the adapter, parked reader, tests and documentation. The coordinating agent connected worker takeover and account metadata. No additional agents were delegated. Model time, token breakdown and cost are unknown. No local builds or checks ran. All six tests below await standard GitHub-hosted CI at handoff.

## Decisions

The [pinned host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1518-L1536) retains a plan across turns. The [window rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex_limits.rs#L16-L101) distinguish omitted positions from explicit replacements. The previous adapter combined nested fields and could reuse a stale deadline. The [new reader](../src/providers/codex/windows.rs) replaces each supplied position, even when null. A missing percentage yields no event, so a previously recorded login reading survives. The reader ignores model allowances. It only retains the tier and the two window projections needed for events.

Missing durations use five hours for paid primary windows, 30 days for Free and Go primary windows and seven days for secondary windows. The [account registry](../src/accounts/subscriptions.rs) records eligible plan metadata and keeps five-hour and weekly usage, consistent with the [profile window selection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/profiles.rs#L624-L638).

The [parked reader](../src/lifecycle/output.rs) previously discarded plan changes. It now coalesces them by field until the worker reclaims the pipe. Reclaim updates the session without publishing an event. The next notification compares projected rows against the last delivered set. A new parent turn clears that set, allowing the new consumer to receive both windows again. Starting a child turn leaves the parent set intact.

## Evidence

The first five rows use [synthetic adapter tests](../tests/codex_windows.rs) in `cargo test --test codex_windows`. The last uses a Tokio duplex pipe in `cargo test --lib parked_pipe_merges_updates_without_marking_them_delivered`.

| Test | Reference case or additional check |
| --- | --- |
| `model_exhaustion_and_incomplete_readings_leave_login_windows_intact` | `a_per_model_codex_limit_does_not_hold_the_plan`, `a_partial_codex_update_keeps_the_other_windows_figure`, `a_model_snapshot_leaves_the_plans_as_it_was`. Checks lease admission at the fallback hold boundary. |
| `omitted_positions_survive_and_explicit_nulls_clear_the_snapshot` | `a_partial_snapshot_keeps_each_field_it_leaves_out`. Checks replacement, explicit null, tier changes and omitted positions. |
| `only_changes_to_projected_windows_count_as_new_readings` | `a_window_with_no_length_takes_its_positions`. Checks clamping, fractional epochs, invalid figures and equivalent repeats. |
| `monthly_reading_sets_the_plan_without_guessing_a_shorter_window` | Free monthly readings reach account metadata without filling the five-hour or weekly slots. |
| `first_notification_after_turn_start_replays_even_a_dropped_reading_once` | `each_turn_gets_the_plans_windows_again_after_a_consumer_dropped_them`. Also checks a child turn. |
| `parked_pipe_merges_updates_without_marking_them_delivered` | `a_reading_that_came_while_parked_is_delivered_when_it_repeats`. Also checks that another position updated only while parked survives a partial repeat. |

## Remaining gaps

The tests exercise the pipe, adapter and synthetic registry directly. Full worker takeover with a separate child process and downstream hub delivery remain unproved here. The adapter treats malformed non-string tiers as unknown. Reset timestamps outside Chrono's representable range yield no reset. Diagnostic fields such as `individualLimit` and `rateLimitReachedType` have no observable window output in the pinned conversion and are omitted from the retained data. Parsing a reset from failure text and handling local time transitions are separate from these notification tests.
