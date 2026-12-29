# Codex retry deadlines and terminal refusals

Assignment 134 ran approximately 17:06–17:12 UTC on 2026-12-28. One delegated agent implemented the provider changes, managed timer, synthetic child, tests and notes. No further delegates or local verification were used. First compilation, first working turn, CI wait, retries, model time, token and cache breakdown, and cost were unknown at handoff.

## Behavior

The [pinned Codex host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1691-L1777) allows ten minutes of consecutive provider retries. This budget is separate from [starting a new turn on an overloaded model](capacity_provider.md). The [adapter](../src/providers/codex/retry.rs) keeps the first monotonic deadline and the most recent error for each retrying turn. The [managed driver](../src/turn.rs) waits for the earliest deadline alongside provider reads and controls. It rechecks the current map before issuing any interrupts. This single owner serializes recovery, expiry and completion without detached timer tasks.

[Model output](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1394-L1416) clears only its own run. User messages, compactions, child activity and completed items leave the timer intact. A terminal frame cancels the timer. Expiry emits one failure for the affected thread and requests its interruption. The adapter tracks the server's outstanding completion separately from the attempt outcome. The worker cannot park while a retry or interrupted retry is outstanding. A child failure leaves the parent report and account alone.

The [error reader](../src/providers/codex.rs) prefers trimmed provider details. It treats the specific workspace-routing refusal in either message field as an HTTP 401, following the [pinned classification](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L3113-L3211). The synthetic registry recognizes a terminal refusal from its structured code or its authentication marker. The Codex wire transcript omits an explicit refusal flag. The first hosted pass caught the extra field added during development. A changed login and a timeout during routing leave readiness intact. A structured plan limit takes precedence over a short retry hint. A quota message takes precedence over an overload marker.

## Evidence

All six [tests](../tests/codex_retry.rs) await standard GitHub-hosted Actions at handoff. Run `cargo test --test codex_retry` there. The first three use paused Tokio time. The managed case uses the compiled-in [fake Codex child](../src/synthetic.rs), temporary state and a loopback hub. Only `retry-child` and `retry-refused` with `fast_capacity_fixture` accelerate the ten-minute timer to 50 ms. The resulting diagnostic still describes the simulated ten minutes.

| Test | Pinned host cases and additional assertions |
| --- | --- |
| `first_notice_fixes_the_deadline_and_last_notice_decides_the_failure` | `a_retry_loop_that_never_recovers_fails_the_turn_ten_minutes_after_its_first_notice`, `a_subagent_ending_on_a_retrying_turn_does_not_put_its_deadline_off`, `a_401_codex_kept_retrying_ends_as_a_refused_sign_in`, `retry_stalled_keeps_turn_running_until_turn_completed`. Checks exact cutoff, interrupt identity, duplicate suppression and outstanding completion. |
| `only_model_progress_or_a_terminal_frame_cancels_a_run` | `model_output_after_a_retry_notice_ends_its_deadline`. Includes reasoning and plan deltas, item start, fresh budget and both terminal paths. |
| `parent_and_child_progress_are_independent` | `a_subagent_turn_that_keeps_retrying_is_ended_too`. Exercises overlapping timers, recovery on each thread and a delayed child completion. |
| `additional_details_and_structured_limits_apply_to_both_terminal_paths` | `a_structured_overload_is_capacity_and_a_quota_stays_a_quota`, `a_rate_limit_is_a_usage_limit_that_holds_the_plan`, `an_errors_additional_details_are_its_text`. Includes empty details and same-thread capacity eligibility. |
| `only_terminal_refusals_suspend_the_matching_synthetic_login` | `a_401_on_a_codex_login_of_its_own_is_a_rejected_sign_in`, `a_401_from_workspace_routing_is_a_refused_sign_in`. Includes the exact five-minute account hold boundary. |
| `managed_expiry_interrupts_only_the_stalled_turn_and_persists_a_refusal` | The child fixture withholds the parent answer until it receives the exact child interrupt. A separate parent stall checks `a_401_from_workspace_routing_is_a_refused_sign_in` through completion and reopened account state. |

## Remaining gaps

Coverage is for active managed turns with identified threads and turns. Unassociated notices, retries starting while a process is already parked, the separate voice loop and maintenance handshakes have no new timer here. A failed parent worker can be retired before its interrupt acknowledgement arrives. The tests do not prove cleanup under blocked pipe writes, simultaneous release from a different process or a ten-minute wall-clock run. No live authentication, token refresh, release, installation or enrollment was exercised.
