# Claude end-of-turn wait on background shells

Assignment 168. An answered Claude turn that has only background commands left can now end after a set time and hand those commands to its driver. Hosted verification pending at integration.

## Tests

All rewrite tests are in [tests/claude_wait.rs](../tests/claude_wait.rs). The pinned tests are in [`runner-rs/src/hosts/claude.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs). All rows await hosted CI.

| Rewrite test | Exact pinned test | Scope |
| --- | --- | --- |
| `an_answered_turn_hands_over_its_shell_when_the_wait_ends` | `an_answered_turn_waiting_only_on_its_shell_ends_and_the_shell_runs_on` | Partial. Checks the clock, the event order and the private record. No process runs or survives. |
| `model_work_and_subagents_outlast_the_wait` | `a_turn_still_working_or_running_a_subagent_waits_as_before` | Adds nested work, tool results, notifications and unknown task kinds. |
| `a_shell_that_ends_in_time_completes_the_turn_without_a_wait` | `the_turn_ends_when_its_background_work_does` | Only the case where the work ends. [claude_background](../tests/claude_background.rs) covers ambient tasks. |
| `a_follow_up_restarts_the_wait_until_expiry_and_is_refused_after_it` | `a_follow_up_sent_while_the_wait_ends_is_refused_for_the_next_turn_not_lost` | Adapter refusal. Carrying the message to the next turn is the driver's part and is not tested here. |
| `a_stop_or_an_exit_during_the_lookup_hands_over_no_shell` | `a_turn_cut_short_while_its_wait_looks_for_shells_leaves_nothing_running` | Partial. The adapter returns no shells to keep. Stopping them is the driver's part. |
| `only_a_shell_with_its_own_output_file_is_retained` | `a_turn_ended_on_its_wait_keeps_its_shell_and_stops_the_rest` | Partial. Uses typed process numbers and files. The sweep of detached jobs is not covered. |
| `only_a_plain_ci_watch_is_recorded` | `only_a_bare_ci_watch_is_one` | Same six commands, plus a pipe, a semicolon and a shortened command. |
| `a_managed_subagent_outlasts_the_wait_and_reads_a_follow_up` | `a_follow_up_is_answered_while_background_work_runs` | Real runner, loopback hub and synthetic child with a 50 ms wait. |
| `the_wait_defaults_to_five_minutes_and_can_be_turned_off` | No direct test | Follows `background_wait` in `runner-rs/src/hosts/mod.rs`. |

The managed test passes trivially until the driver is connected. After that it guards against ending a turn while a subagent works. It reads the SQLite acknowledgment as `i64` and converts with `try_from` in both directions.

## Behavior

1. `background_wait_s` sets the wait in seconds and defaults to 300. Numeric strings work. Zero, negative and non-finite values wait without a limit, as do values too large for the clock.
2. The clock runs when Claude has answered, every follow-up is read, no stop is pending and every listed task is `local_bash` or `monitor`. Any other task kind counts as model work.
3. Model output, a tool result, a task notification or a new follow-up stops the clock. It restarts from zero on a later frame that is none of these. A status frame does not extend it.
4. At expiry the adapter refuses follow-ups and ignores further output, except after a stop. The driver has this time to find the shells.
5. The turn then completes with its saved answer, usage and one `background_wait` diagnostic. The adapter closes input and cannot reuse the process.
6. A stop during the lookup ends the turn as interrupted. An exit during the lookup keeps the answer. Neither hands over any shells.

Task descriptions are redacted before use. Commands, process numbers and output files are only in the returned record. The pinned host sends that record as a `background_kept` event, which its driver removes. Returning it separately means it cannot be uploaded by mistake.

## Driver hooks

These are public methods on `Adapter`, in [wait.rs](../src/providers/claude/wait.rs).

| Hook | Driver action |
| --- | --- |
| `claude_wait_deadline()` | Sleep until this time in the managed turn loop. Recompute it on every pass. Check it before `claude_deadline()`. |
| `claude_wait_expired()` | Returns `Held` once. Stop reading provider output, then find the listed shells. |
| `Shell::retain(pid, output_file)` | Mark a shell that will stay. It refuses a file that does not end in `/tasks/<task_id>.output`. |
| `Held.status_file`, `Held.stopped` | Record the exit status file and any stopped helper processes. |
| `claude_wait_finish(held)` | Returns the effects to apply and the shells to watch. If it returns no shells, stop everything found in the lookup. |
| `Held::record()` | Gives the private record in the pinned `background_kept` shape. Store it locally and never upload it. |

## Managed integration

The managed driver now tracks a separately spawned synthetic command and hands it to the watcher. Only the fixed fixture child may survive the turn. The provider cannot name a host process to keep.

## Limitations

- No process was inspected, signaled or kept. Shell survival, exit codes, detached jobs and cleanup of leftover processes are unproved.
- `Shell::retain` checks only the file name. The driver must confirm that the process belongs to this Claude and is not a command inside the shell.
- As in the pin, a CI watch takes the first number in the command. `gh pr checks --interval 30 958 --watch` is recorded as pull request 30.
- A command shortened to 300 characters is never recorded as a CI watch, because more work could follow it. The pin does not make this exception.
- The voice driver does not use the wait, which matches the pin.

## Work record

One delegated agent, with no nested agents. The start time was not recorded. Reading was in progress at 18:39 UTC on 2026-12-28. No local build, test, lint or formatting ran. First compile, model time, waits, token and cache use, and cost are unknown.
