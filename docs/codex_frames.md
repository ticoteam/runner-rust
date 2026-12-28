# Codex request and event evidence

Assignment 123 compares the [pinned host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs) and [skill name rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/company_skills.rs) with the [adapter](../src/providers/codex.rs). The first clock reading was 2026-12-28 16:28:59 UTC. The exact start is unknown. One contributor handed off the source for central verification at approximately 16:33 UTC. No local build, test or formatting run took place. First compilation, working turn, final result and per-contributor usage remain unknown at handoff.

## Decisions

The runner already has a persisted identity during a resume. It can use that identity for the initial handoff. A different ID returned by an optional resume now needs a fresh confirmation. A process emits its first confirmation with the first valid parent turn and keeps it across subsequent turns. A server question, even one sharing a numeric ID with a pending request, does not resolve that request.

The [worker](../src/turn.rs) can reuse a confirmed Codex process under the existing keeper key across a change of staged skills. An outstanding roots request remains part of opening the session. A turn waits for that exchange before the driver admits its prompt. The adapter caches successful sets, sends an empty list on removal and retries a refused initial set on the next turn. The pin continues after a refusal. This implementation stops the opening handshake if an earlier nonempty set may still be present. This stricter choice prevents the next prompt from seeing the previous skill directory. The normal fresh-server refusal remains optional.

Explicit skill selections use the [staging validator](../src/services/skills.rs). Each valid name on a parent user input yields a started and completed pair with one stable item ID. The start event includes the name. Neither event includes the input path. Client input receipts remain independent of skill evidence. A steer whose destination has ended can return to the queue. The existing synthetic message `turn already ended` joins the three pinned refusal forms. Other steer errors fail the turn.

## Evidence map

The [in-memory tests](../src/providers/codex/frames.rs) use synthetic JSON-RPC frames and ordered effects. Run `cargo test --locked --lib providers::codex::frames::` on a trusted standard GitHub-hosted runner. All rows await hosted results at handoff.

| Rewrite test | Pinned tests | Evidence and boundaries |
| --- | --- | --- |
| `server_request_ids_never_consume_the_clients_pending_response` | `a_server_request_is_answered_on_its_own_id`, `each_server_request_gets_a_deliberate_answer` | Numeric and string IDs, collisions with initialize, stale and duplicate replies, fixed unattended responses and unsupported methods. Elicitation still cancels and legacy methods remain unsupported. |
| `only_an_unwritable_turn_returns_a_refused_steer_to_the_queue` | `a_steer_into_a_turn_that_just_ended_is_refused_not_failed` | Expected turn and client IDs, three refusal messages, synthetic compatibility and a negative control. No concurrent process scheduling in this test. |
| `thread_options_and_turn_mode_are_consistent_on_start_resume_and_fork` | `no_thread_keeps_a_codex_memory_outside_the_repository`, `a_thread_gets_the_bots_verbosity_and_none_on_default`, `a_thread_is_started_resumed_and_forked_at_the_turns_effort`, `a_turn_carries_the_threads_folder_model_and_mode_and_asks_for_reasoning_summaries`, `threads_and_turns_ask_only_mcp_elicitations` | Inspect request fields, absent defaults and policy consistency. Fork is explicit. No automatic provider migration or actual permission decisions. |
| `only_the_first_valid_parent_turn_announces_the_thread` | `a_thread_is_confirmed_by_its_first_turn_not_by_thread_start` | Fresh and replaced IDs, child, blank and foreign starts, response before and after start, ordered status and one confirmation. |
| `explicit_skill_inputs_are_counted_once_per_item_and_only_by_name` | `only_a_skill_input_item_counts_as_a_skill_use` | Duplicate selection, both item phases, second input, child input, text, mention, synthetic shell notification, invalid names, empty ID and input receipt. |
| `staged_company_directory_goes_only_to_the_root_request` | `company_skills_are_a_root_of_the_runners_own_never_codex_home` | Configure twice, verify one staged path and its absence from thread and process arguments. No filesystem activity. |
| `warm_root_changes_and_removal_precede_the_next_input` | `the_app_server_gets_the_turns_skill_root_once_and_a_refusal_still_runs_the_turn`, `a_turns_own_company_skills_folder_keeps_the_app_server_and_is_given_to_it` | Unchanged set, replacement, removal, old response ID, premature notification and prompt order on one adapter. |
| `refused_initial_roots_are_optional_but_stale_roots_block_the_prompt` | `the_app_server_gets_the_turns_skill_root_once_and_a_refusal_still_runs_the_turn` | Initial refusal and retry, rejected clear, missing result during replacement and late answer. |

The [existing ordered exchange](../tests/ordered_frames.rs) also covers `an_archived_thread_is_unarchived_and_resumed` with a synthetic refusal. This slice leaves end-to-end keeper rotation, timeout races, legacy request variants, real provider behavior, context retention across compaction, routed sessions, release checks and cross-platform process behavior unproved. It changes no credential flow, sandbox policy, tool execution or permissions.
