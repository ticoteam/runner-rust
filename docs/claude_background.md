# Claude background work and follow-ups

Assignment 122 ran from approximately 16:28 to 16:33 UTC on 2026-12-28. One delegated agent worked on it without further delegation. No local builds or checks ran. All cases below await standard GitHub-hosted CI at handoff. First compile, first passing turn, model time, token and cache breakdown, waits and cost are unknown.

## Decisions

The [pinned host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3216-L3290) can receive a successful result while background work continues. The [adapter](../src/providers/claude.rs) bills each result once and retains the latest eligible answer and stop reason. Either a successful result or the main session's next task snapshot can finish the turn. Ambient and already awaited tasks do not hold it open. The terminal batch includes usage when available, the final answer when nonblank, completion and idle. An error, interrupt or unread follow-up prevents publication of a held answer.

A follow-up invalidates the held answer. A result implicitly consumes the first prompt. Each later input must be replayed before a result can answer it. Known UUIDs handle duplicate and out-of-order replays. The [ordered fallback](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3067-L3093) applies to an explicit replay with an absent or unfamiliar UUID. The synthetic CLI can also echo an exact generated UUID without a replay flag. An empty zero-turn success before the prompt is read cannot settle the turn or charge usage.

A human steer sends background requests for active top-level foreground subagents in tool ID order, followed by the priority `next` message. A compaction refresh is ordinary input. The [tool lifecycle](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3583-L3719) follows task updates and launch acknowledgments separately from the session snapshot. A background call ends on its notification, which can identify the tool by task ID alone.

The [managed turn loop](../src/turn.rs) uses a 120 second deadline for a warm echo, 120 seconds of silence after a result with unread input, and 20 seconds for a blocking limit notice. Further main model work cancels the notice deadline. Interrupts use the existing stop grace.

## Evidence pending CI

| Test | Behavior |
| --- | --- |
| [claude_background](../tests/claude_background.rs) · `either_the_snapshot_or_the_result_can_complete_an_answer` | Both orderings, nested snapshots, ambient and awaited tasks, exactly one final batch |
| `every_steer_needs_a_main_replay_then_an_answer` | Reordered, repeated, nested and UUID-less replays across two follow-ups |
| `the_last_answer_waits_for_background_work_even_after_the_replay` | Latest answer wins with both results billed |
| `a_steer_moves_only_open_main_agents_and_notifications_end_them_once` | Ordered control requests, launch before or after task update, ID lookup, status and usage |
| `a_stop_owns_the_terminal_event_even_if_the_last_task_finishes` | Interrupt response and interrupt result, late task removal, no stale final |
| `a_resume_notice_cannot_answer_the_prompt_or_charge_the_turn` | Previous shell notice followed by empty success |
| `errors_and_unread_input_cannot_publish_a_held_answer` | Provider error and early process exit |
| `only_a_provider_notice_blocks_steers_and_model_work_reopens_input` | Model prose, synthetic notices and resumed work |
| [Provider unit tests](../src/providers/claude.rs) | Three paused-clock schedules cover read deadline extension, paid overage, repeated rejection, stop and stale warm output |
| [Managed runner](../tests/runner.rs) · `claude_reads_a_hub_follow_up_before_background_completion` | Loopback hub, [synthetic child](../src/synthetic.rs), input acknowledgment, tool completion before the sole final message and accumulated usage |
| [Meter resets](../tests/claude_reset.rs) and [progress](../tests/claude_progress.rs) | Two existing accounting cases send all billable results before the empty snapshot. One child-tool case now requires notification before completion. |

## Remaining gaps

This change covers stream events and synthetic child control. An optional command-only background wait with retained shell processes, process ancestry checks, reaping and exit-status files, and the related `background_kept` diagnostics remain unsupported. There is no simulated process retention in these tests. Managed Claude input acknowledgment still occurs on write. The adapter waits for replay before completing, but recovery of an unread follow-up across a process crash remains unproved. Deadline tests exercise adapter state with a paused clock. They do not establish OS kill timing, behavior of malformed stdout, or equivalent deadlines in the separate voice driver. No live provider was contacted.
