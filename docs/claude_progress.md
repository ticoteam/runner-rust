# Claude progress and tool ordering

Assignment 106 ran from approximately 15:45 to 15:49 UTC on 2026-12-28. One delegated agent worked on this change with no further delegation. Model time, usage breakdown and cost are unknown. No local builds or checks ran. The six [synthetic cases](../tests/claude_progress.rs) and unchanged recorded provider replays await standard GitHub-hosted verification at handoff.

## Decisions

The [adapter](../src/providers/claude.rs) previously forwarded thinking fragments and waited for the complete tool call. The [pinned host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3468-L3620) signals each new main thinking block with an empty thought delta. Subsequent thinking fragments can trigger another empty signal after ten seconds. A monotonic clock lets tests exercise the exact boundary without sleeping.

The adapter keeps the first completed thinking block's message ID only. In the pinned Claude 5.1+ convention a subsequent nonblank block can introduce the next tool. The adapter emits that line as progress before the first tool event. It discards the candidate at an intervening non-tool block or a new message. A child stream cannot publish or consume the parent's introduction. A progress message never supplies the final answer.

Calls that can be identified immediately get an empty summary at block start. The first complete input may add a public summary or a background flag. Active calls retain only event metadata and whether input is pending. A turn keeps the IDs of ended calls to suppress late duplicates. Bash, Skill, Task, Agent and Monitor wait for complete input. Monitor starts in the background. The [pinned tool contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3726-L3814) excludes server arguments and allows a validated skill name. The synthetic tests check every emitted event for a marker placed in private fields.

| Test in `cargo test --test claude_progress` | Behavior under test |
| --- | --- |
| `streamed_call_can_gain_a_label_once_and_never_reopen` | Early start, ignored input fragments, one path update and repeats before and after the result |
| `child_calls_keep_their_parent_and_only_report_visible_changes` | Parent ID, server argument suppression, background update and completion |
| `input_dependent_tools_wait_and_skill_arguments_stay_private` | Deferred starts, shell action labels, Monitor, subagent type and skill validation |
| `thinking_signals_are_empty_and_new_blocks_restart_the_interval` | One thousand fragments, immediate second block, child isolation and the ten-second threshold |
| `progress_precedes_the_early_call_and_never_becomes_the_answer` | Progress before an early call, child isolation, repeated blocks and empty final result |
| `progress_is_scoped_to_adjacent_blocks_on_supported_models` | Deferred shell call, version and date gates, blank lines, intervening blocks and changed message IDs |

## Remaining gaps

The tests use in-memory frames. They do not measure process, upload or UI timing. The model convention depends on the provider designating a second completed thinking block as a user-facing update. The adapter cannot determine its meaning independently. It requires a nonempty message ID and a canonical Claude model name for this behavior. Decorated model identifiers and malformed frames remain unproved. The change does not establish parity for background task scheduling, cancellation, capture or recovery.
