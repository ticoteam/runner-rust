# Pi process lifetimes

Assignment 142 compared process exit, retention, idle expiry and Stop with the
pinned [Pi host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs)
and its [tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L3386-L3539).
Every child is the runner's synthetic Pi and every hub is loopback.

## Decisions

An exit during a turn fails it with `exit_code` and `process_exit`. The pin
prefers a failure Pi had already reported over the bare exit status. The adapter
discarded that report, so a usage limit followed by an exit looked like a crash
and could not select a fallback. `pi_exit` now keeps the reported text and its
limit flag. As in the pin, this path omits the provider code and class. A
requested Stop still ends as an interruption. An exit with no earlier report
uses the shared process diagnostic.

The shared exit handler in [providers.rs](../src/providers.rs) now calls pi_exit before classifying a generic crash.

The existing driver keeps only a child
whose turn completed. A replacement resumes the same session ID. The driver
owns the Stop deadline, so an unanswered `clear_queue` cannot leave a turn
running. No new synthetic child case was needed: `compact-check` exits when its
expected compaction is missing, `pi-ack-reject` fails a turn while staying
alive, and `sleep-without-stdout` never reads a request.

## Evidence map

The new tests are in [pi_lifetimes.rs](../tests/pi_lifetimes.rs).

| New test | Pinned test in hosts/pi.rs | Scope |
| --- | --- | --- |
| `an_exit_reports_the_failure_pi_already_gave_before_its_status` | Failure half of `a_pi_that_exits_fails_its_turn_and_the_next_turn_starts_it_again_on_the_same_session` | Exit code 3, limit and plain reports, no report, repeated exit. Report precedence comes from the pinned `finish` function and has no pinned test of its own. |
| `only_a_completed_pi_is_reused_and_a_cold_one_resumes_the_same_session` | `a_pi_that_exits_fails_its_turn_and_the_next_turn_starts_it_again_on_the_same_session`, failed half of `a_kept_pi_is_stopped_once_idle_and_one_whose_turn_failed_is_not_kept`, reuse part of `a_threads_turns_share_one_pi_that_waits_in_the_pool_between_attempts_with_its_token_blanked` | The shipped command runs two attempts per case. Checks the cold or warm flag, resumed session, thread ID at admission and, on Linux, the number of live children at completion. |
| `an_idle_pi_serves_another_turn_until_its_deadline_then_exits` | Idle half of `a_kept_pi_is_stopped_once_idle_and_one_whose_turn_failed_is_not_kept` | A real child under the public `Keeper`, with simulated idle time. The same process serves two turns, then closes its stderr after expiry. |
| `an_unanswered_stop_ends_at_exit_and_its_late_answer_reaches_nobody` | Adapter part of `a_stop_whose_caller_stops_waiting_on_pis_answer_still_ends_the_turn` and `a_stop_whose_turn_settles_before_pi_answers_never_aborts_the_next_turn` | One clear request, no abort, one interruption, stale answer ignored by the next turn. |
| `a_stop_pi_never_answers_still_ends_the_turn_and_frees_its_place` | `a_stop_whose_caller_stops_waiting_on_pis_answer_still_ends_the_turn` | A managed Stop with a child that never reads. Checks the two second fallback, no remaining child on Linux and a following turn in the only slot. |

## Limits

- The pin drops a separate Stop caller while a spawned timer holds the fallback.
  Here the turn driver sends Stop and owns the timer, so there is no equivalent
  caller to drop. The managed test covers the outcome. It does not cover a
  dropped turn future, drain or lease loss during the wait.
- The fallback here is two seconds after Stop. The pin allows two seconds for
  the clear and ten more for the abort. A slow but responsive Pi can be stopped
  earlier here.
- Integration corrected the idle interval. The pin's hosts/pi.rs selects
  warm::IDLE (900 seconds). The other keeper interval is 120 seconds.
  The Pi case checks a retained process at 899 seconds and release at 900
  seconds from its next park using the same policy as the managed worker.
- The idle test supplies its own small process owner. It covers the keeper and
  real pipes, not the private managed worker or the heartbeat that prunes it.
- If Pi settles and then exits before resolving a late steer, the turn reports a
  process failure. The pin has already completed that turn. Changing this needs
  driver support, because a completed turn with an undelivered input would
  otherwise prompt the dead process.
- For Pi, a signal exit is reported as code -1. The pin reports the signal.
- Token blanking, retained users and relays, grace before SIGKILL and spawn
  cleanup from the neighboring pinned tests are not covered here.
- Live child counts are checked only on Linux.

## Record

One subagent worked on this slice with no delegates. The first clock observation
was 17:27:20 UTC on 2026-12-28. The adapter change and five tests were written by
17:30:30 UTC. Model time, token categories, cost and first compile are unknown.
Nothing was built, tested, linted or formatted locally. All checks, including
rustfmt, are pending the coordinated GitHub-hosted run.
