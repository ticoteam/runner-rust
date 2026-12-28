# Antigravity work and output boundaries

Assignment 163 compares [the pinned Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs)
with the synthetic [ACP adapter](../src/providers/acp.rs).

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
| `managed_refusals_keep_the_saved_binding_with_and_without_partial_text` | `a_refusal_before_any_work_keeps_the_saved_conversation` (managed) |
| `a_managed_first_turn_refused_before_work_saves_no_conversation` | `a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded` (managed) |

The managed tests start a separate synthetic runner process for each turn,
use a loopback hub and read the saved binding from the temporary database.

Targeted hosted command for a trusted revision on standard GitHub-hosted Ubuntu x64

```sh
cargo test --locked --test acp_boundaries --test acp_interruptions --test acp_selection --test agy_usage --test agy_silence --test agy_sessions --test extra_frames --test providers --test providers_replay --test live_features
```

## Integration

No hook in shared code is required. The adapter calls and driver paths
already exist. The managed tests use the existing fixtures `ok`,
`acp-held-limit` and `acp-limited`. No Git hook was added or needed.

These tests read no SQLite `INTEGER` column. The one query reads text.

## Decisions

- An unproved new conversation is dropped when the next turn begins, not
  when the refused turn ends. Final events keep the same thread id, so
  strict replay output does not change there.
- A chunk without text produces no event and does not start a message,
  even when it names one. The pin also ignores its text and message id.

## Differences and limits

- The adapter has no time limit for a resume request. The pinned tests
  `any_other_resumed_turn_agy_does_not_confirm_begins_a_new_conversation_after_the_wait`
  and `a_resume_slower_than_other_requests_may_be_still_continues_the_conversation`
  are not covered.
- A resume refused for quota, transport or sign-in reasons stops the turn
  instead of starting a replacement.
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
  managed replacement or a live service.

UTC checkpoints on 2026-12-28: source review 18:29:17, call sites checked
18:32:18, adapter edits and tests written by 18:34:31, this document
after that. No delegated agents. The start time, token use, cost and
hosted results are unknown.
