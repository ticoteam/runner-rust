# Claude echo and session identity

Assignment 186 started at 19:23 UTC on 2026-12-28. One delegated agent worked on it without further delegation. No local build, test, lint or format command ran. Every case below awaits standard GitHub-hosted CI. First compile, first passing run, model time, tokens and cost are unknown.

The reference is `runner-rs/src/hosts/claude.rs` at [c4cf6bd113](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L2601-L2796).

## Decisions

1. A kept process must return the prompt under the ID it was written with. Until then its output belongs to no turn. A new process owes no echo before its answer counts.
2. Before the echo, the main session's init and rate limits are used. Other system notices and command lifecycle frames are ignored. Everything else is dropped, including its usage, and marks the process as having done work of its own. That covers messages, results, compaction, task snapshots, other echoes and unknown frame types.
3. A turn that completes after such work is still a good turn, but its process is not kept. The same applies to any turn whose prompt was never echoed under its own ID, including a first turn.
4. An init or echo that names another session fails the turn at once and stops the process. The thread keeps its own session ID, so the next turn resumes that conversation. A frame with no session name is not a mismatch. An empty name is, as in the pin.
5. The echo is due within 120 seconds of the write. Other output does not extend this. The failure text now matches the pin.
6. A kept process that exits before the echo fails the turn. The prompt is never written again.
7. A stop before the echo removes the deadline. Earlier output stays hidden, and only the answer to the stop or the existing stop grace ends the turn. Previously any result ended it.
8. An init without a session name now confirms the known session. It was ignored before.

The pin requires a replay flag on the echo. This adapter also accepts a frame without the flag if the random ID matches exactly, because existing synthetic children repeat the input unchanged. A flag that is present and false is refused.

## Managed process checks

The driver checks the echo before parking the process. Result timing excludes frames received while waiting for a prompt echo. The `claude-echo` case in [synthetic.rs](../src/synthetic.rs) uses the launch session and emits stale, mismatched and missing echoes.

The child numbers the prompts it has read. A reply numbered 1 comes from a new process, which checks reuse independently of the runner's own `warm` field.

## Tests

| Rewrite test | Pinned test |
| --- | --- |
| `state_reported_before_each_echo_keeps_the_process` | `what_claude_says_of_its_state_before_each_echo_keeps_it_for_every_turn` |
| `a_managed_claude_that_echoes_each_prompt_serves_every_turn` | `what_claude_says_of_its_state_before_each_echo_keeps_it_for_every_turn` |
| `work_before_the_echo_is_dropped_and_the_process_is_not_kept` | `what_a_kept_claude_says_before_it_reads_the_message_is_not_the_turns_and_it_goes` |
| `only_the_main_replay_of_the_written_id_is_an_echo` | `what_a_kept_claude_says_before_it_echoes_the_messages_own_id_is_not_the_turns` |
| `a_managed_claude_that_spoke_before_its_echo_is_replaced_after_the_turn` (`late`) | `what_a_kept_claude_says_before_it_reads_the_message_is_not_the_turns_and_it_goes` |
| `a_managed_claude_that_spoke_before_its_echo_is_replaced_after_the_turn` (`stale`) | `what_a_kept_claude_says_before_it_echoes_the_messages_own_id_is_not_the_turns` |
| `a_first_turn_echoed_without_its_id_completes_but_is_not_kept` | `a_claude_that_echoes_a_message_without_its_id_is_not_kept` |
| `a_managed_claude_that_echoes_without_the_id_is_replaced_after_the_turn` | `a_claude_that_echoes_a_message_without_its_id_is_not_kept` |
| `another_session_before_or_in_the_echo_fails_the_turn_and_stops_claude` | `a_kept_claude_that_names_another_session_fails_the_turn_and_goes` |
| `a_managed_claude_in_another_session_fails_the_turn_and_the_next_resumes` | `a_kept_claude_that_names_another_session_fails_the_turn_and_goes` |
| `a_prompt_that_is_never_echoed_fails_at_the_bound_however_busy_claude_is` | `a_kept_claude_that_never_echoes_the_message_fails_the_turn_in_time_and_goes` |
| `a_kept_process_that_dies_before_its_echo_fails_without_a_replacement` | `a_message_a_kept_claude_took_before_dying_is_never_sent_again` |
| `a_managed_claude_that_dies_on_a_prompt_never_gets_it_again` | `a_message_a_kept_claude_took_before_dying_is_never_sent_again` |
| `a_late_echo_inside_the_bound_admits_the_answer` | No direct test. Covers the echo deadline in the pinned reader. |
| `a_stop_before_the_echo_lifts_the_deadline_but_not_the_fence` | No direct test. Covers the pinned reader's fence during a stop. |
| `a_frame_that_names_no_session_is_not_another_session` | No direct test. Covers the session check in the pinned reader. |
| `a_new_process_may_name_its_own_session` | No direct test. Covers the session check in the pinned reader. |

The three deadline and stop cases are unit tests in [echo.rs](../src/providers/claude/echo.rs). The others are in [tests/claude_echo.rs](../tests/claude_echo.rs).

## Limitations

- The missing echo is tested on a paused clock in the adapter. A managed case would take the full 120 seconds, since this crate has no shorter test bound. The driver's kill at that deadline is not exercised here.
- The managed cases infer process replacement from the child's prompt count and the `warm` field. They do not check that the old process ID has gone.
- A JSON line that is not an object is discarded before the adapter sees it. The pin counts one before the echo as unattributed output.
- Once the prompt is echoed, a later init that names another session moves the thread to it. The pin does the same.
- Process tree, transcript, sign-in and program replacement checks for a kept Claude are outside this assignment.
- These tests use synthetic frames. They do not show which frames an installed Claude Code version sends before its echo.
