# Antigravity work and output boundaries

Assignment 163 compares [the pinned Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs)
with the synthetic [ACP adapter](../src/providers/acp.rs). Assignment 174 adds
the [logical thread](../src/continuity/acp.rs) used by managed sessions.

Hosted verification is pending. Nothing here has been compiled or run.

## Behavior

A conversation opened during a turn is provisional. It is kept once the
model works in it or the prompt succeeds. If the prompt is refused first,
the saved conversation stays. A resumed conversation is always kept when
its prompt is refused.

These gaps were found by reading and changed in the adapter:

- A message or thought chunk without text now counts as work. A quota
  notice, and a line break after it, still do not.
- A new conversation refused before any work is not used by the next turn
  on the same adapter. That turn opens another one.
- A stopped prompt that ends with a result object keeps its provisional
  conversation. An error or an empty result does not.
- Blank text at the start of a reply no longer causes a paragraph break
  before the first readable text.
- Text before and after a cancelled question is joined by exactly one
  blank line in the final answer.

The other rules in the table already matched by reading. They now have
direct tests.

## Logical thread and provider conversation

The pin names a thread before Antigravity starts and records the agent's
own conversation separately. The hub never sees the conversation id. The
managed runner now does the same:

- `bindings.thread` holds the logical thread, a new UUID on the first turn.
  The hub sees it in the start receipt, events and source continuations.
- `acp_conversations` maps that thread to the provider conversation. Work or a successful result saves the pair under the current slot, nonce and owner. The cursor and prompt receipts still wait for hub acceptance.
- The adapter still receives and returns only the provider conversation.
  Its frames, unmanaged use and strict replay do not change.
- A replacement changes the conversation and keeps the thread.
- A broken conversation is let go and its thread is kept. A turn that must
  continue it stops. The next ordinary turn opens another conversation with
  the history, under the same thread.
- A binding without a row predates the split. Its saved id is used as the
  conversation and stays the logical thread.
- A Clear or a finished side session also removes the unused row.

## Evidence

| New test | Pinned test |
| --- | --- |
| `a_tool_ends_the_message_before_it_and_only_later_text_is_the_answer` | `a_tool_boundary_excludes_earlier_chunks_from_the_final_message`, `the_reply_streams_as_agy_sends_it` |
| `a_thought_is_work_but_neither_cuts_nor_joins_the_answer` | `a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded` (thoughts are an added case) |
| `updates_without_text_prove_work_and_a_quota_notice_does_not` | `a_replacement_refused_before_any_work_keeps_the_saved_record`, `agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit` (chunks without text are an added case) |
| `a_notice_inside_a_longer_answer_is_part_of_the_answer` | `agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit` |
| `blank_text_opens_no_paragraph_and_an_empty_chunk_keeps_the_next_break` | `a_new_message_starts_a_paragraph_and_pieces_of_one_message_join_with_nothing` in [the shared host module](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/mod.rs) (blank and empty chunks are added cases) |
| `text_on_both_sides_of_a_question_joins_with_one_blank_line` | No exact pair. Follows the pinned `add_piece` rule |
| `a_turn_cut_short_keeps_its_partial_text_out_of_the_answer` | `a_turn_cut_short_fails_and_a_tool_seen_only_in_an_update_still_ran` |
| `a_tool_seen_only_in_updates_is_reported_once_before_a_refusal` | `a_turn_cut_short_fails_and_a_tool_seen_only_in_an_update_still_ran` |
| `a_resumed_conversation_refused_before_work_is_kept_warm_and_cold` | `a_refusal_before_any_work_keeps_the_saved_conversation` |
| `a_replacement_refused_before_work_gives_way_to_the_saved_conversation` | `a_replacement_refused_before_any_work_keeps_the_saved_record` |
| `a_new_conversation_is_continued_only_after_work_or_success` | `a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded` |
| `a_stopped_prompt_commits_its_conversation_only_with_a_result` | `a_stopped_turn_is_cancelled_in_agy_and_its_process_kept` (partial: process reuse is not checked) |
| `managed_refusals_keep_the_saved_binding_with_and_without_partial_text` | `a_refusal_before_any_work_keeps_the_saved_conversation`, `turn_launch_keeps_the_bot_identity_and_a_supervisor_only_record` (managed, thread and conversation ids only) |
| `a_managed_first_turn_refused_before_work_saves_no_conversation` | `a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded` (managed) |
| `managed_selection_failure_retires_the_worker_and_preserves_the_binding` in [acp_selection](../tests/acp_selection.rs) | `a_replacement_refused_before_any_work_keeps_the_saved_record` (partial: refused replacement case) |
| `a_replacement_changes_the_conversation_and_never_the_thread` | `a_conversation_agy_did_not_resume_is_replaced_and_the_turn_runs_once` (saved ids only) |
| `a_broken_conversation_is_let_go_and_its_thread_is_kept` | `a_thread_whose_conversation_has_a_broken_thinking_signature_goes_on_in_a_new_one_told_everything`, `a_turn_that_must_continue_its_conversation_stops_rather_than_start_another` (saved ids only) |
| `a_binding_from_before_the_split_keeps_the_thread_the_hub_knows` | No exact pair. Covers this runner's older bindings |
| `a_rejected_completion_or_clear_leaves_no_stray_conversation` | No exact pair. Covers settlement and Clear |
| `a_fallback_is_offered_and_continued_by_its_thread` | No exact pair. Covers source continuations |

The last five are unit tests in [the continuity module](../src/continuity/acp.rs).

The managed tests start a separate synthetic runner process for each turn,
use a loopback hub and read the saved binding from the temporary database.
Selection tests run their last two turns in one process and check only the
threads the hub receives.

At revision `a3f1bf6` the managed refusal test failed. It seeded the session
with a different `synthetic_case`, which is part of the session's identity,
so the second turn could not find the first binding. Both turns now use one
case. The message selects the fixture's behavior: `Seed ACP fixture`
succeeds, and `Require ACP load` needs `session/load` with the exact id
`acp-fixture-provider`.

Targeted hosted command for a trusted revision on standard GitHub-hosted Ubuntu x64

```sh
cargo test --locked --lib continuity::
cargo test --locked --test acp_boundaries --test acp_interruptions --test acp_selection --test agy_usage --test agy_silence --test agy_sessions --test extra_frames --test providers --test providers_replay --test live_features --test source_binding --test continuity
```

## Integration

The managed runner uses separate provider and logical identities.

- [continuity.rs](../src/continuity.rs) declares the module, creates its table,
  resolves the conversation after the required-thread check, carries the
  thread in the plan, proposal and source descriptor, and settles both ids
  together.
- [turn.rs](../src/turn.rs) assigns the thread after `Plan::open` and uses it in
  the start receipt and events.
- [handoff.rs](../src/turn/handoff.rs) reserves a fallback under the thread and
  posts no later identity for a primary.
- [agy_sessions.rs](../tests/agy_sessions.rs) expects a broken conversation to
  keep its thread. It previously expected a new one.

The two refusal cases also need the seed and load behavior in
[synthetic.rs](../src/synthetic.rs). No Git hook was added or needed.

The pairing columns are text. The restart test also checks whether a completion proposal exists.

## Decisions

- An unproved new conversation is dropped when the next turn begins, not
  when the refused turn ends. Final events keep the same thread id, so
  strict replay output does not change there.
- A chunk without text produces no event and does not start a message,
  even when it names one. The pin also ignores its text and message id.

- The thread is assigned after `Plan::open`, so direct users of that API
  keep one id for both roles.

## Differences and limits

- The new `replacement_work_is_durable_before_the_completion_cursor` case exercises a replacement with partial output, a successful result without a text update and a refusal before work. It reads the synthetic database while the provider or hub is blocked. After stopping the process it checks replay bytes, key, prompt counts and the next session load. This case [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52366522555).
- After a broken conversation, the next session is reported as `new` with
  `resume_failed`. The pin resumes its logical thread and replays history.
- A pinned installation keeps the conversation in a private file which this
  runner does not read. An imported thread is tried as the conversation.
- A runner from before the split would treat the logical thread as the
  conversation after a downgrade.
- [Request deadlines](acp_open.md) apply to each setup call. Unanswered loads and ordinary refusals now trigger a replacement when the turn permits one.

- A failed `authenticate` request always ends the turn. The pin continues
  for some computer sign-ins.
- Permission requests during setup or for another session are cancelled.
  The pin allows them once.
- Session ids with characters other than ASCII letters, digits, `-` and
  `_` are rejected.
- After a stop, usage and answer events are discarded.
- A managed failure sends its partial text as the completion text with
  the outcome `failed`. The adapter sends no `message` event for it.
- The managed tests do not cover a stopped provisional conversation, a
  successful managed replacement or a live service. Unit tests cover the
  ids saved after a replacement. Event thread ids have no direct test.

UTC checkpoints on 2026-12-28: source review 18:29:17, call sites checked
18:32:18, adapter edits and tests written by 18:34:31, this document
after that. No delegated agents. The start time, token use, cost and
hosted results are unknown.

Assignment 174 UTC checkpoints on 2026-12-28: source review 18:49:23, call
sites read 18:50:33, module and hooks drafted 18:53:03, consumers checked
18:54:39, tests and this document after that. No delegated agents. Token
use, cost and hosted results are unknown.

## History after an accepted replay

The [live settlement](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2319-L2324) records the last completed message. The [startup retry](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L600-L675) marks the attempt synced without writing the cursor. The next [prompt](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/prompt.rs#L771-L781) slices the history included in the claim. There is no additional HTTP history fetch here.

At 50710e8 the rewrite advanced the cursor for both schedules. The follow-up separates accepted replay from live settlement. Both preserve the proved ACP pairing. The managed regression sends the same sequence twice and inspects the next provider request. Four synthetic markers represent the seed, a message between turns, the second turn and a newer contribution. The expected counts in order are 0001 after live acceptance and 0111 after a forced restart and accepted replay. The fixture writes counts only. A failed replay must never launch another provider to redo the turn.
