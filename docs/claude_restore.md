# Claude missing-session recovery

Assignment 159, completed at approximately 18:21 UTC on 2026-12-28. The exact dispatch time, model time, token and cache use, and cost are unknown to the worker. One agent did the work without delegation. Nothing was compiled, formatted or run locally. **Every test below awaits central CI.**

## Behavior

The [pinned reader](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L2887-L2944) starts a missing saved session once more as a new session with the same thread ID. The [adapter](../src/providers/claude/restore.rs) makes the same decision in separate steps, because its driver owns the process.

1. An error result beginning `No conversation found with session ID` holds the failure until exit. The turn must have resumed or forked a session. It must not be stopped, already restored or marked `require_existing_session`.
2. Input echoes and an ignored empty result do not count as work. Any other frame does, including initialization and a rate limit reading. Work before or after the missing-session error makes the failure final.
3. A nonzero exit or a signal allows a replacement. A clean exit does not. This covers a child that closes stdout and is then stopped by the runner.
4. The replacement keeps the thread and turn IDs, drops the fork source, starts the session meter at zero and receives the full prompt. It cannot restart again.
5. Follow-ups written to the missing session go behind that prompt in their original order. They get new UUIDs and no priority. Newer steers follow them. A steer that arrives between the error and the exit is refused, so the driver keeps it.
6. A capacity continuation requires its original session. It fails immediately with Claude's error and never repeats the work.

`claude_replacement` borrows the failed adapter. If the new process cannot start, the original failure still applies.

## Tests

| Rewrite test | Pinned test |
| --- | --- |
| `a_missing_session_waits_for_exit_then_restarts_once_under_the_same_thread` | `a_zero_turn_error_before_the_prompt_is_still_the_turns_outcome` |
| `a_second_missing_answer_and_an_unrelated_early_error_fail_the_turn` | `a_zero_turn_error_before_the_prompt_is_still_the_turns_outcome` |
| `a_child_stopped_after_its_output_closed_can_still_be_replaced` | `a_missing_session_answer_from_a_claude_stopped_after_its_output_closed_still_restarts` |
| `a_required_session_fails_at_once_with_the_original_error` | `a_capacity_continuation_with_a_missing_claude_session_never_restarts` |
| `a_managed_required_session_is_never_sent_to_a_replacement` | `a_capacity_continuation_with_a_missing_claude_session_never_restarts` |
| `follow_ups_move_behind_the_full_prompt_and_ahead_of_newer_steers` | `a_missing_session_restores_with_its_follow_ups_in_order` |
| `a_managed_turn_restores_history_and_an_acknowledged_follow_up` | `a_missing_session_restores_with_its_follow_ups_in_order` |
| `any_work_or_a_clean_exit_or_a_stop_prevents_the_restart` | No direct test. Covers the guards in the pinned reader. |
| `a_fork_with_a_missing_source_restarts_as_its_own_new_session` | No direct test. Covers the fork guard in the pinned reader. |

All rewrite tests are in [tests/claude_restore.rs](../tests/claude_restore.rs). The pinned tests are in `runner-rs/src/hosts/claude.rs`.

The managed restore case also covers `a_new_session_in_place_of_a_missing_one_reports_the_notes_its_replacement_prompt_gave` in `execute/tests.rs`. The failed resume must have omitted the unchanged list. The child checks that the replacement gets it and the hub checks the receipt.

## Managed restoration

The driver replaces a failed process only while the attempt is still running and after the adapter reports that it is safe. The replacement uses the same workspace, relay, account, skills, public thread and existing admission. It receives a rebuilt prompt and a fresh goal check. The synthetic child checks fixed prompt markers internally. The hub counts writes using the redacted capture.

## Limitations

- A child that reports the error but keeps running is killed after five seconds. The pinned reader closes stdin and has no such limit. This adapter leaves stdin open so that a stop in that interval can still be written.
- Output after the missing-session error ends the turn with that error and is not shown. The pinned reader keeps reading until exit.
- A replacement that does not launch leaves the original failure. No test injects that launch error.
- The closed-output case is tested through exit codes in the adapter. The managed fixture exits by itself, so the driver's stop is not exercised here.
- A goal turn is supported by the driver but has no missing-session test. The separate voice driver never resumes a Claude session and does not use this path.
- The managed required-session test uses `continue_thread`. It does not create the preceding capacity failure.
- These tests use synthetic frames. They do not show how an installed Claude Code version words the error.
