# Codex goal turns and commands on a parked process

Assignment 161 compared what happens to a Codex app server between attempts with the pinned [Codex host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs). The source review was under way at 18:15 UTC on 2026-12-28 and the code, tests and this page were written by 18:28 UTC. The exact start, token usage and cost are unknown. Nothing was built, formatted, linted or run locally. All results await GitHub-hosted CI.

## Gap

Codex starts another turn by itself while a thread's goal is active. The runner waits two seconds for one before it ends an attempt. A turn that started later was read by the parked reader and dropped, so it kept spending with nobody receiving it. Its completion could also end the next attempt. Separately, a command that Codex never reported as complete held the kept process for up to four hours.

## Behavior

The state is in [park.rs](../src/providers/codex/park.rs). It is lent to the pipe while the process is parked and returned to the adapter on reuse.

- A turn that starts on a thread with an active goal gets `thread/goal/set` with status `paused`, then `turn/interrupt` for that exact turn. The interrupt goes out when the pause is answered, refused or five seconds old. This covers a start left unread in the pipe before parking and one that arrives later. See the pinned [turn/started branch](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1431-L1477), [stop](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L2044-L2090) and [park](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L2782-L2813).
- Goal status comes from Codex notifications and from successful goal controls. A repeated start, an ended turn, a subagent's turn and a thread without an active goal cause no write.
- The next attempt waits until the pause is settled and the interrupt is written. It does not wait for the interrupt's answer. A closed pipe, a partial write or a wait of 15 seconds makes the process unfit for reuse.
- Every main-thread turn started while parked is recorded as ended. Its late frames cannot name or finish the next attempt's turn. Requests sent while parked have string ids, so a late answer cannot match a numeric adapter request.
- At parking, and when a parked turn completes, commands of ended turns are compared with `thread/backgroundTerminals/list`. All pages share ten seconds. A command whose named process is not live stops holding the kept process. A command without a named process is released only when every live terminal belongs to another command. A failed list changes nothing. See the pinned [comparison](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1964-L2042).
- A user `/compact` retires the process even if the same attempt then runs a follow-up. Running, interrupting and retrying turns are still refused. See the pinned [release gates](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L782-L857).

## Managed handoff

The keeper takes the candidate under the pool lock, then releases the lock before requesting the pipe. The idle task drains available records and keeps ownership while a pause or interrupt is outstanding. A one-shot channel wakes that task even if no process output is arriving. A failed handoff ends the old writer before any cold replacement can open its thread.

## Evidence map

The rewrite tests are in [codex_park.rs](../tests/codex_park.rs). All pinned names are in hosts/codex.rs unless noted.

| Rewrite test | Pinned test | Scope |
| --- | --- | --- |
| `a_goal_turn_buffered_before_parking_is_paused_then_interrupted_once` | `a_goal_turn_started_as_the_app_server_is_parked_is_paused_and_interrupted` | Goal state from a notification or a control answer. Repeated start and a turn after the pause. |
| `a_goal_turn_started_while_kept_is_interrupted_even_when_its_pause_fails` | `a_goal_turn_codex_starts_while_the_app_server_is_kept_is_paused_and_interrupted` | Refused and unanswered pauses, and a second goal turn. |
| `ended_child_and_goalless_turns_are_left_alone_while_kept` | None. Follows the pinned `turn/started` branch. | Paused, complete, cleared and absent goals, a subagent, another thread and an ended turn. |
| `takeover_waits_for_the_goal_pause_and_the_stopped_turn_cannot_end_the_next` | `the_next_attempt_takes_a_kept_app_server_only_after_its_goal_pause_has_landed` | Write order on one pipe, then late frames around the new turn's id. |
| `an_unanswered_pause_bounds_takeover_and_a_broken_pipe_refuses_it` | None. Follows the pinned `take_kept` wait. | An unread start at takeover, process exit and a partial write. |
| `only_commands_with_a_live_terminal_hold_the_kept_process` | `a_command_in_a_live_background_terminal_still_holds_the_process`, `a_kept_app_server_whose_commands_ended_goes_idle_after_its_turn` | Paging, a repeated cursor, unnamed processes and a recheck at the next park. Covers the hold, not the uploaded event. |
| `a_failed_or_late_terminal_list_keeps_its_commands_running` | None. Follows the pinned `settle_commands` failure branch. | Refusal, missing data and a ten second timeout. |
| `commands_of_failed_and_parked_turns_are_checked_after_those_turns_end` | `a_command_of_a_turn_an_error_ended_does_not_outlive_the_retry` | The command is released when the retry parks. The pin ends it before the retry. |
| `an_earlier_subagent_command_holds_the_process_past_an_interrupted_turn` | `an_earlier_turns_subagent_tool_still_holds_the_process_after_a_later_turn_is_interrupted`, `fv_trace_an_interrupted_turn_is_parked_once_it_ends` (hosts/codex/tests/fv_trace.rs) | Phase gate and activity across two parks. |
| `manual_compact_prevents_reuse_even_after_another_turn` | `an_app_server_given_a_compact_or_whose_lease_was_lost_is_not_kept` | The compact half only. `refused_handoffs_leave_the_parked_generation_intact` in [kept_sessions.rs](../tests/kept_sessions.rs) covers a lost lease. |
| `managed_attempt_reuses_the_process_after_its_parked_goal_turn_is_stopped` | `the_next_attempt_takes_a_kept_app_server_only_after_its_goal_pause_has_landed` | Shipped command against a loopback hub, with warm reuse confirmed. |
| `managed_compact_command_is_followed_by_a_fresh_process` | `an_app_server_given_a_compact_or_whose_lease_was_lost_is_not_kept` | Shipped command. The compact half only. |

## Main turn ownership after the second review series

The [managed fixture](../tests/runner.rs) exercises `a_codex_command_without_a_terminal_ends_in_its_own_attempt` against the behavior of [the pinned settlement test](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L5075). A delayed empty list and a two-page empty list must deliver the interrupted shell event to the first attempt. A live process or a refused list must leave the command open. All four schedules expect a warm second attempt with no shell event. The pin can transfer the host while the list is outstanding. This implementation delays transfer until the check ends. A paused-clock [reader test](../src/lifecycle/output.rs) exercises interleaved notifications, a partial record, a different request ID and EOF.

## Limitations

- At c10612f the terminal check happens after the attempt. The follow-up in [commands.rs](../src/turn/commands.rs) checks the main turn before applying its final event. All pages share a ten-second deadline and a change in lease control stops the check. An interleaved frame is left for the normal reader and cancels this check. In that case the parked reader can release the process later without a tool end reaching the old attempt. The same limitation applies to an interrupted shutdown, a subagent or an unreadable list.
- At c10612f and 5afa9ad the shared driver allowed two seconds after interruption. The follow-up below extends this for acknowledged Codex stops only when the process can be kept.
- A goal start that the operating system has not yet delivered at takeover can still be read by the next attempt. The pipe is drained first, which narrows that race without removing it.
- At c10612f and 5afa9ad, the compact gate looked only at the last prompt. The later process-lifetime checks passed at dd63718. The managed maintenance fixture failed at dd63718 and passed at 036f49c.
- A goal paused while parked stays paused until a new goal revision or control sets it active, as in the pin.
- The fixtures imitate the app server protocol. No real Codex process, account, installation or release was used.

## Saved-session compaction after 5afa9ad

The pin distinguishes [preparation on an existing thread](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L2590) from [an explicit command](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L2674). The [adapter](../src/providers/codex/compaction.rs) waits for acceptance and a matching terminal notification for maintenance. It remembers an early terminal notification while the request is outstanding. The runner limits opening to 30 seconds, the Codex request to 120 seconds and the post-acceptance wait to 540 seconds. Cancellation can end the wait sooner. The caller retires the writer on failure and waits for exit before launching a replacement. A required continuation cannot silently switch threads. An explicit user command returns on acceptance but prevents later parking.

The [dd63718 run](https://github.com/ticoteam/runner-rust/actions/runs/52404659867) ran the following cases.

- [Adapter frames](../src/providers/codex/frames.rs) cover three kinds of terminal notification in both orders, conflicting responses, exit, interruption, wrong thread and a late duplicate from a known maintenance turn.
- [Process reuse](../tests/codex_park.rs) distinguishes manual compaction from a temporary stall. A follow-up on the same process cannot erase the manual command.
- [Managed restart](../tests/source_binding.rs) checks outgoing methods, session identity, the failure diagnostic, replacement and subsequent resume. This case failed at line 306. Switching fixture cases selected a fresh session before compaction. The correction keeps the fixture key constant across each history. The historical inventory linked the similar Pi case only.

Remaining limitations include notifications without a turn ID, concurrent activity on the same thread and the timing of cancellation while changing processes. A thread-only notice cannot identify a particular compaction. The fixture sends no live prompts. The failure detail uses a fixed description to keep private server text out of reports.

## Acknowledged interruptions after 5afa9ad

The [pinned host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L791-L824) gives a running turn whose interrupt was accepted up to 15 seconds to end before reuse. The [driver](../src/turn.rs) now keeps reading after an acknowledgment for the current main turn. The reply must match the outstanding request ID, contain a successful result and agree with the turn ID if present. A second reply cannot restart the clock. Lease loss wakes the reader during the wait. Reuse still requires an actual terminal event and an accepted attempt completion.

The ordinary two-second shutdown grace remains in force for unconfirmed requests, non-reusable workers and update drains. The additional wait ends by the attempt deadline. The driver holds the attempt open during this interval. The [model trace](proof_fidelity.md) uses the shorter test clock and exercises a separate release schedule.

The dd63718 run passed the [paused clock](../src/providers/codex/frames.rs) cases for failed, mismatched and repeated receipts. The [managed test](../tests/runner.rs) passed with an immediate end, a three-second delayed end and a missing end. The first two require a warm successor and the third requires a fresh process.

## Continuation checks after dd63718

The [pinned execution cases](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs) distinguish the saved conversation from the process serving it. The follow-up reports process reuse in `timings.warm`. An ordinary resumed conversation has null reason and detail. Successful maintenance gives the reason `compacted` for that turn alone. The maintenance diagnostic goes into the attempt journal and a token event with a request list contributes to its model call count. An adapter without a request list cannot supply that count.

| Synthetic check | Observation required |
| --- | --- |
| [Codex required continuation](../tests/source_binding.rs) | A different thread gets no resume, compact or prompt request. The correct thread gets a resume and a failed compact, without a replacement. A later ordinary turn can still resume the original. |
| [Pi saved session](../tests/runner.rs) | One maintenance diagnostic and one reported model request. The same process handles the prompt after compaction. A refusal takes the replacement path. |
| [Pi legacy rotation limits](../tests/runner.rs) | Three prompts remain on one thread and one process even with both obsolete limits set to one. The first prompt includes the stage policy. Both later prompts use the short reminder. |
| [Claude at the next message](../tests/claude_transcript.rs) | The child counts four messages for three turns. Only message two contains the standalone maintenance command. The public response contains the answer to message three. |

The Claude comparison is partial. The pinned cold fixture starts a separate process for the maintenance command. The rewrite test exercises warm reuse with a transcript and verifies order inside the process. Earlier inventories attributed that Claude case to the Pi test. Keep their original counts as historical results. The [separate debug run](https://github.com/ticoteam/runner-rust/actions/runs/52406607949) passed these checks at 036f49c. No optimized or additional platform evidence was collected for this follow-up.
