# Antigravity prompt silence and work after an answer

Assignment 137 compares [the pinned Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs)
with the synthetic [ACP adapter](../src/providers/acp.rs),
[watchdog](../src/providers/acp/watch.rs) and
[child activity checks](../src/providers/acp/watch/children.rs).

## Behavior

The managed driver starts the 15-minute interval on the first successful
prompt write. A standalone adapter uses the time it produces the write.
A steer shares the outstanding watch. Matching session updates about
messages, thoughts, tools, terminals, plans and compaction count as progress.
Client requests also count. Usage metadata, diagnostic text, unrelated
session updates and individual RPC responses do not extend the interval.

A pending or running tool suspends expiry. A completed or failed tool
restarts the interval when it leaves no other work. A provider child
launch continues to suspend expiry after the launch call completes.
A failed launch removes that protection. A current prompt needs no
child record for this rule. The watchdog rechecks the deadline on wake.
On expiry it checks the [broken conversation fixture](agy_sessions.md)
and any outstanding quota notice before giving the ordinary silence
failure. The adapter emits one failure and idle status, closes input
and requests termination. A later turn must handshake again.

After a successful end, a different rule applies. A command belonging
to this turn can delay completion for up to 30 minutes of quiet.
A daemon cannot. Schedules and children with evidence of current work
keep the turn open until they finish or the runner stops it. When work
ends, agy has ten seconds of quiet to begin a reply. A reply can end
with a usage update or two minutes of silence. The adapter rejects
steering during the wait, cancels on interruption and retains prompt
usage even on process exit. The [existing keeper](../src/lifecycle/output.rs)
independently tracks schedules and non-daemon commands.

The synthetic case `acp-children` accepts a `fixture_children` session
update with subagent records keyed by child ID, inbox arrays keyed by
conversation ID and swarm members keyed by role. Snapshots replace
file polling. A classic child must have a launch from the root tied to
a call from this turn. A direct report or a system message naming it
in metadata ends the wait. A swarm worker uses its roster entry even
when board traffic fills the root inbox. A stopped, killed or parked
member does not hold the turn. The reader considers at most 64 children
and 256 messages per inbox. It retains matching launch IDs only.

## Evidence

[Integration tests](../tests/agy_silence.rs) use a paused Tokio clock
at the normal intervals. The managed test uses a loopback hub,
temporary state and a fake CLI. Its `acp-silent` fixture accelerates
the watch to 200 ms after the first text chunk. The existing
`acp-broken-silent` fixture does so after the synthetic step arrives.
The unit test in the watchdog covers delayed admission. The following
cases await coordinated GitHub-hosted verification.

| Pinned test or function | Rewrite evidence |
| --- | --- |
| `a_prompt_agy_goes_silent_on_fails_and_its_process_goes`, `call`, `read` | `only_progress_and_requests_refresh_the_prompt`, `only_the_first_write_excludes_the_admission_wait`, `managed_silent_worker_fails_once_after_streaming` |
| `a_tool_running_longer_than_the_silence_wait_holds_the_prompt_open` | `all_open_calls_must_end_before_the_clock_restarts` |
| `a_child_agent_working_on_after_its_launch_holds_the_prompt_open`, `a_child_launch_that_failed_leaves_a_silent_prompt_watched` | `child_launch_survives_completion_but_failure_rearms_the_clock` |
| `child_agents_are_agys_own_subagent_and_swarm_launches_only` | `only_provider_launches_suspend_silence` |
| `a_broken_signature_agy_logs_before_going_silent_still_lets_the_conversation_go`, `prompt` | [Existing managed recovery](../tests/agy_sessions.rs) and `quota_and_cancellation_take_precedence` |
| `a_child_agy_reports_idle_without_send_message_is_no_longer_at_work`, `a_child_agent_still_at_work_holds_the_turn_until_it_reports` | `child_work_ends_on_a_direct_report_or_system_idle_notice`, `unproven_or_dead_children_do_not_hold_an_answer` |
| `a_swarm_worker_is_at_work_by_the_live_roster_not_by_its_board_notices`, `a_swarm_worker_is_at_work_when_the_roots_inbox_is_full_or_unreadable` | `roster_decides_even_with_board_traffic_or_an_unreadable_inbox` |
| `a_command_agy_left_running_holds_the_turn_until_its_reply`, `a_command_ending_with_no_reply_ends_the_turn_after_the_settle_time`, `hold` | `command_end_allows_a_reply_then_usage_or_quiet_settles_it`, `hold_keeps_answer_usage_even_when_the_worker_exits` |
| `a_schedule_agy_set_holds_the_turn_past_a_commands_quiet_time`, `a_command_left_by_an_earlier_turn_does_not_hold_the_next`, `a_stop_while_the_turn_waits_on_a_command_ends_it_and_cancels_in_agy`, `a_command_that_never_reports_back_ends_the_turn_and_pins_its_process` | `only_this_turn_waits_for_the_command_or_schedule` plus [existing parked command coverage](../tests/kept_sessions.rs). Cancellation uses a schedule. Process pinning and the turn timer are tested separately. |

Targeted hosted command for a trusted revision on standard GitHub-hosted Ubuntu x64

```sh
cargo test --locked --lib --test agy_silence --test agy_sessions --test agy_usage --test kept_sessions
```

## Remaining differences

No provider home is consulted. Native child-file discovery, the per-file
byte limit, symlink handling, five-second file polling, concurrent record
writes and child-based pinning of a parked process remain outside this
fixture. Child snapshots are supplied through synthetic frames and
require the launch to have arrived first. General step errors and lost
answer continuation still need separate coverage. The managed test
observes streamed progress and failure. Exact OS process death timing,
late wakeups and live service behavior are unproved. No account or
installation was used.

The first recorded checkpoint was 2026-12-28 17:16:37 UTC during source
review. The main watchdog was written by 17:23:45 UTC, the managed test
by 17:26:01 UTC and the delayed-write and EOF checks by 17:26:55 UTC.
One delegated agent, no nested agents. Exact start, model time, waits,
token and cache breakdown, cost, compile and hosted outcomes were unknown
at handoff. No local build, test, formatting or lint run.
