# Codex managed requirements

Assignment 183. An administrator can forbid the approval policy or sandbox that the runner asks Codex for. Codex then refuses `thread/start` or `turn/start`. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`: `hosts/failure.rs`, `hosts/codex.rs`, `execute.rs`, `execute/turn.rs` and `execute/tests.rs` under `runner-rs/src`.

Work began at 19:13 UTC on 2026-12-28 and the source was drafted by 19:17 UTC. Nothing has been compiled, formatted or run. Hosted verification is pending. First compile, first passing run and usage are unknown.

## Status

The [adapter part](../src/providers/codex/requirements.rs) is written. The managed part needs changes in files outside this assignment, listed under [Integration needed](#integration-needed). Until they land, the four `managed_` tests are expected to fail.

## Decisions

- Only a refusal of `approval_policy` or `sandbox_mode` counts, and only as the answer to a thread open, `turn/start`, `review/start` or `thread/goal/set`. The same words in a tool result, reply or later turn error have no special meaning.
- The reason gives the setting and the bare name of its value, for example ``approval policy `Granular` ``. Everything inside the value's brackets is dropped because a sandbox can list private paths.
- The failure is `validation_error` with code `codex_requirements`, not retryable and not a limit. It places no hold on the login.
- A refused goal request does not fall back to a plain turn. If the goal was set and the turn was then refused, no goal receipt is kept, so the next attempt sets it again.
- A refused thread answer sets both `codex_requirement()` and the existing `codex_refusal()`. The session opener already reports the second one.
- A refusal during a capacity retry clears the pending retry. Otherwise the driver would replace the reason with its message about an unconfirmed retry.

## Differences from the pin

- The pin tries a refused resume once more and then a new thread, which is refused for the same reason. Here the first refusal ends the turn and the saved thread is kept.
- The pin does not recognize a value with a backtick or more than 512 characters of contents. This parser does, so a long list of folders is still hidden.
- The wording is new. It keeps the setting, the value and `requirements.toml`.

## Tests

All are in [tests/codex_requirements.rs](../tests/codex_requirements.rs). Run `cargo test --locked --test codex_requirements` on a hosted runner. The first reference test is in `hosts/failure.rs`. The others are in `execute/tests.rs`.

| New test | Reference test |
| --- | --- |
| `a_refused_setting_is_named_without_its_private_contents` | `a_codex_managed_requirement_fails_once_and_names_the_setting` |
| `an_unrelated_refusal_keeps_its_own_words` | `a_codex_managed_requirement_fails_once_and_names_the_setting` |
| `a_refused_thread_is_not_retried_or_replaced` | `a_codex_managed_requirement_refusing_the_thread_fails_the_turn_with_its_reason` |
| `a_refused_task_goal_sends_no_plain_turn_and_leaves_no_receipt` | `a_codex_managed_requirement_refusing_a_task_goal_turn_is_not_sent_again_as_a_plain_turn` |
| `managed_turn_refusal_fails_once_with_its_reason` | `a_codex_managed_requirement_refusing_the_start_fails_the_turn_once_with_its_reason` |
| `managed_thread_refusal_fails_unstarted_with_its_reason` | `a_codex_managed_requirement_refusing_the_thread_fails_the_turn_with_its_reason` |
| `managed_fallback_refusal_keeps_the_primary_limit` | `a_codex_fallback_its_managed_requirements_refuse_keeps_the_reason_and_the_primarys_limit` |
| `managed_held_fallback_refusal_waits_and_says_why` | `a_held_logins_codex_fallback_its_managed_requirements_refuse_waits_out_the_hold_and_says_why` |
| `a_later_turn_starts_without_the_earlier_refusal` | None |

The managed fallback tests use Claude as the limited primary. The pin uses Pi. They also cover a refused thread, which the pin's fallback tests do not.

## Integration

The driver reports refused settings as non-retryable validation errors and leaves an unopened thread unstarted. For a refused fallback it retains the primary limit and any usage and follow-ups already recorded. A held primary names the refused setting in its hold explanation. Two additional Codex fixtures exercise thread and turn refusal. The native goal test checks the sanitized setting and failure code. Strict replay remains enabled and the recorded transcripts contain no managed refusal.

## Limits

- The match depends on Codex's current English wording. Other wording is handled as an ordinary failure.
- After a refused turn, a goal already set on the Codex thread stays set there. Only the runner's receipt is withdrawn.
- A thread refused during a compaction pass is tried once more in the replacement session, because the driver discards the compaction error.
- No real Codex, login, `requirements.toml` or workspace policy was used. The assignment touches no SQLite code.
