# Session notes, commands and rules across turns

Assignment 170, worked on 2026-12-28 from about 18:37 to 18:42 UTC. It compares managed prompt delivery with [`execute/tests.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs) at the pinned revision. The wording and implementation are independent. **Nothing here has been compiled or run. Every test awaits central CI.**

## Changes

All of these are in [`src/services/prompts.rs`](../src/services/prompts.rs).

- A resumed Claude or Pi session keeps the repository rules it accepted when the rest of the prompt is sent in full. This applies when the session is short of room, its size is unknown or a fallback session ran in between. A compaction then gives back only the rules.
- A command or goal control sends its exact text and reports no note lists. It no longer discards unchanged rules that the session already held. It never counts as giving rules, and an edit seen during a command sends them again.
- A compaction now forgets the rules together with the note lists. Previously the full prompt that followed hid the stale record.
- A stateless task still receives its whole prompt each turn, apart from rules it already holds.

These behaviors already existed and now have tests: the opening lines of a short prompt, note receipts, separate fallback notes, and replacement notes placed before the final card.

## Tests

All rewrite tests are in [`tests/session_notes.rs`](../tests/session_notes.rs). Unless marked, pinned tests are in `execute/tests.rs`. The rewrite tests exercise plans and rendering directly. The pinned tests mostly run a fake provider, so these pairs do not cover process delivery.

| Rewrite test | Pinned test |
| --- | --- |
| `each_short_prompt_opens_with_its_own_run_until_context_may_be_gone` | `a_resumed_claude_turn_is_given_its_standing_lines_again_only_after_they_may_be_gone` |
| `a_session_without_room_repeats_everything_except_the_rules_it_holds` | `a_compaction_during_a_turn_gives_back_the_repo_rules_it_left_out_after_each_boundary` (the case without room), `a_session_near_its_compact_at_or_of_unknown_size_gets_the_whole_prompt` (partial) |
| `a_stateless_task_repeats_everything_except_the_rules_it_holds` | No direct test. Covers a condition in `execute/turn.rs`. |
| `a_failed_turn_never_counts_as_giving_the_rules` | `a_turn_that_does_not_complete_leaves_its_repo_rules_to_be_given_again` |
| `a_command_sends_only_its_text_and_gives_nothing_to_the_session` | `a_command_turn_does_not_count_as_giving_the_session_its_repo_rules`, and `a_turn_reports_each_notes_list_as_given_held_or_retracted` in `prompt.rs` (command and control cases) |
| `a_command_keeps_only_unchanged_rules_that_were_already_held` | No direct test. Covers the held condition in `execute/turn.rs`. |
| `receipts_follow_the_text_each_session_received` | `a_turn_tells_tico_which_notes_lists_its_prompt_gave` (rendering only), `a_compaction_that_gives_back_the_notes_a_turn_held_reports_them_as_given` |
| `a_replacement_gets_the_whole_prompt_with_notes_ahead_of_the_card` | `a_replacement_prompt_is_a_new_sessions_whole_prompt_whatever_the_thread_was_told`, `a_new_sessions_notes_go_before_the_run_header_which_ends_the_prompt`, `a_session_the_provider_refuses_on_the_new_plan_is_replaced_and_says_so` (partial) |
| `a_fallback_session_holds_its_own_notes_and_leaves_the_primarys_rules` | `a_resumed_fallback_side_session_is_not_given_unchanged_notes_again` (task model case) |

## Managed integration

Restored Claude sessions and compactions reset rule receipts. Replacement prompts omit notes from the displaced session.

## Decisions and limits

- The pinned runner also holds rules on Codex and Antigravity, which do not report compaction to it. This runner sends them again there, because it cannot tell whether they survived. That costs tokens and is a deliberate difference.
- A resumed fallback session gets the rules every time. The pinned quota fallback does the same. Its task model path can hold them.
- Bare `/compact`, `/goal` and `/review` messages are still sent verbatim without a command reference. The pinned runner requires the reference.
- The driver takes the receipt from the plan after a provider run. A stop, or the exit of a retained server, before the prompt is written may still report notes as given. This was found by reading the driver and has no test. `a_turn_whose_harness_never_took_its_prompt_reports_no_notes_given` remains only partly covered, by the launch failure path that ends before the receipt is read.
- Not covered here: Codex standing lines as additional context, the `run_notes` negotiation, quota fallback processes, repeated compaction in one turn and Antigravity history replay.
- These tests read no SQLite rows directly, so no integer conversion arises.

One agent did this work without delegation, local builds, tests, formatting or lint. Model time, token and cache use, and cost are unknown.
