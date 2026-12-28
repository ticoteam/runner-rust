# Fallback sessions

Assignment 167. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, `runner-rs/src/execute/tests.rs`, with its callers in `runner-rs/src/execute.rs` and `runner-rs/src/execute/turn.rs`. Work began at 18:37:46 UTC on 2026-12-28. The code and tests were drafted by 18:45 UTC. Hosted verification pending at integration.

## Rules

- A tool ends the chance of any fallback, named or company. Text alone does not, because a quota notice can arrive as a message. Previously any text also stopped it.
- A busy model that has already answered keeps its own thread. It never moves.
- When the hub accepts source continuations and this hop's thread is reserved for one, the turn does not move again.
- A completed turn keeps its answer when its session cannot be saved. The runner adds a diagnostic and sends one completion. Previously the error replaced the completion and stopped the runner.
- A failed save of a side session is a diagnostic for every outcome. The next fallback starts a new side session if no earlier one was saved.
- A limited primary whose save fails can still move to its fallback.
- An interrupted primary still returns an error when its save fails. Its yield could otherwise promise a session that does not exist.
- After a failed save, the turn offers no continuation and does not keep its process.
- A side session that was refused or missing is reported as `new` with `fallback_side`. Its loss is not reported as a loss of the primary session.

Task side sessions were already stored per model, and `compact_first` already started a new one on a fallback hop. This assignment adds managed tests for that behavior and does not change [the session store](../src/continuity.rs).

The rules are in [src/turn/held/sessions.rs](../src/turn/held/sessions.rs).

## Tests

The first two are unit tests beside the code. The rest are in [tests/fallback_sessions.rs](../tests/fallback_sessions.rs) and run the development binary with synthetic providers, one process per claim.

| New test | Pinned tests |
| --- | --- |
| `only_tools_reservations_and_busy_answers_keep_a_limited_turn` | `a_tool_the_drive_saw_before_it_failed_keeps_the_turn_from_any_fallback`, `a_turn_at_capacity_after_it_acted_keeps_its_thread_and_the_next_turn_continues_it` (the decision not to move only) |
| `only_an_interrupted_primary_treats_a_failed_save_as_fatal` | `a_completed_turn_is_not_replayed_on_fallback_when_local_session_state_cannot_be_saved` |
| `a_tool_before_the_limit_ends_the_turn_and_a_notice_does_not` | `a_turn_whose_tool_ran_before_its_quota_ran_out_never_falls_back`, `a_turn_whose_tool_ran_never_takes_the_companys_fallback_either` |
| `a_finished_turn_survives_each_failed_session_save_without_a_replay` | `a_completed_turn_is_not_replayed_on_fallback_when_local_session_state_cannot_be_saved` |
| `a_failed_save_on_either_hop_keeps_the_fallback_answer` | None. It extends the completed-turn rule to both hops |
| `a_task_keeps_one_side_session_per_fallback_model` | `a_tasks_next_limit_fallback_on_the_same_model_resumes_its_side_session`, `a_fallback_hop_leaves_the_primarys_saved_session_for_its_next_turn` |
| `a_limit_mid_turn_resumes_the_side_session_a_held_turn_used` | `a_primary_out_of_quota_mid_turn_resumes_the_tasks_side_session_on_its_fallback`, `a_fallback_hop_leaves_the_primarys_saved_session_for_its_next_turn` |
| `compacting_first_replaces_only_the_side_session` | `a_limit_fallback_told_to_compact_first_begins_a_new_side_session` |
| `a_lost_cleared_or_chat_side_session_starts_again_as_a_fallback` | `a_limit_fallback_begins_a_new_side_session_when_its_last_one_cannot_serve` (refused and cleared cases) |

`a_resumed_fallback_side_session_is_not_given_unchanged_notes_again` is already covered by `task_and_limit_side_sessions_hold_only_the_lists_the_child_received` in [tests/runner.rs](../tests/runner.rs).

Counts from SQLite are read as `i64`. The tests bind no Rust size and compare no SQLite integer to a collection length, so neither checked conversion is needed.

## Managed integration

The turn loop routes eligible limited replies and handles failed local saves. Managed fixtures exercise text before refusal and action before refusal separately.

## Limitations

- The pin returns an error when it cannot save a primary that failed. Here that turn reports its own failure with a diagnostic and can still use its fallback. This is a deliberate difference.
- A database error during settlement, after the hub accepts the completion, still stops the runner.
- A tool that runs on a fallback hop is covered by the unit test only. The managed test runs its tool on the primary.
- The source reservation rule is also covered by the unit test only. The managed fixture does not negotiate `source_continue`.
- `a_task_model_fallback_runs_aside_and_the_next_turn_resumes_the_primary_session` has no new managed counterpart. The refused case uses that mode but does not return to a primary.
- The side session tests use Codex as the primary and Pi as the fallback. Claude and Antigravity side sessions are not covered here.
- A changed login for a side session is not tested here.
- The pin also blocks fallback for native commands, active chat goals and paid or voice turns. This assignment did not check those rules.
- The managed tests do not inspect the resumed side prompt.
