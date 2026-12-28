# Codex child cleanup

Assignment 189. When a Codex turn ends and its process is not parked, the attempt now waits up to six seconds for that process to be reaped. If it cannot confirm that, it says so in a `diagnostic` event with no process count and completes. A separate task keeps the child handle and finishes the cleanup.

The code is in [reaper.rs](../src/turn/process/reaper.rs) and [process.rs](../src/turn/process.rs). It is independent of the pinned implementation in [`runner-rs/src/hosts/codex.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs).

First edit 2026-12-28 19:40 UTC. Nothing has been compiled, formatted, linted or run yet. The tests through the executable need the integration below.

## Tests

| Rewrite test | Pinned test | Coverage |
| --- | --- | --- |
| `a_pending_reaper_is_reported_at_six_seconds_and_still_finishes` | `a_reaper_that_never_finishes_cannot_hold_the_attempt_open` | Same six seconds on a paused clock, same live cleanup afterwards. Also sees it finish. |
| `a_failed_wait_is_incomplete_at_once_and_has_no_count` | `a_failed_wait_reports_incomplete_cleanup` | Same report without a count |
| `a_pending_reaper_holds_the_attempt_for_only_six_seconds` | `a_reaper_that_never_finishes_cannot_hold_the_attempt_open` | Through the executable. Checks the report, one completion and a wait of at least six seconds. |
| `an_interrupted_wait_is_reported_without_a_count_or_a_delay` | `a_failed_wait_reports_incomplete_cleanup` | Through the executable |
| `a_late_owned_child_is_still_reaped_after_the_report` | None, additional | A real child on a paused clock. The task confirms the reap after the report and then releases what it held. |
| `interrupted_and_successful_waits_both_stop_the_owned_child` | None, additional | A real child |
| `an_already_reaped_child_needs_no_signal_or_report` | None, additional | A real child that exited by itself |
| `a_reaped_child_is_success_even_if_the_deadline_has_passed` | None, additional | Paused clock |
| `cancelling_the_waiter_leaves_the_cleanup_running` | None, additional | Paused clock |
| `only_the_synthetic_fixture_selects_a_control` | None, additional | Setting only |
| `a_reaped_child_leaves_no_cleanup_report` | None, additional | Through the executable, with a live and an already exited child |
| `a_parked_child_is_not_waited_for` | None, additional | Through the executable |

The tests through the executable are in [tests/codex_reaper.rs](../tests/codex_reaper.rs). Their hub binds port zero on loopback and passes on the assigned port after checking that it is at least 1024. The others are unit tests beside the code. Real children there are `/bin/cat` with piped input.

## Decisions

- The deadline starts at the first forced stop of a child and is shared by later ones. A turn that already timed out stopping its child does not wait another six seconds.
- The child is signaled before the reaper task starts. Signals still go only through the existing child handle, and on Linux to the private group that the unreaped child leads.
- Only a successful wait on the child marks it reaped. A failed wait ends the watch at once. Dropping the handle then leaves the child to Tokio, which stops and reaps it in the background.
- The turn's limit scope, plan home and fixture script stay with the reaper task until the child handle is gone.
- `Fixture::kill` was unbounded and now fails with `TimedOut` after the same six seconds. This applies to every provider. A caller that replaces a process therefore returns an error and does not open the session a second time.
- On systems other than Linux, stopping a child that was already reaped now succeeds, as it already did on Linux.

## Synthetic controls

`integrations.faults.codex_reaper` accepts `success`, `pending` or `interrupted`. It is ignored unless `integrations.faults.synthetic` is true. Any other value is an error at startup.

- `pending` stops the child but starts waiting for it one second after the deadline.
- `interrupted` stops and reaps the child, then reports the wait as failed.

## Managed use

The engine loads a synthetic control at startup. When a Codex child cannot be kept, the attempt waits for the cleanup watch and appends a diagnostic if the wait fails or expires. The detached task still owns the child. [Hosted x64 at 89fa2a0](https://github.com/ticoteam/runner-rust/actions/runs/52372096444) passed the executable controls and the unit check for eventual reaping.

## Writer identity during cleanup

The [later managed checks](../tests/codex_reaper.rs) originally switched from one synthetic case to another. That changes the [session identity](../src/state.rs). The [32280c1 run](https://github.com/ticoteam/runner-rust/actions/runs/52380544456) failed both the delayed and unconfirmed replacement checks. Their corrected fixture uses one case with different requests. Before acknowledging each completion the test hub reads the primary slot owned by that attempt from the disposable database in read-only mode. The two attempts must use the same slot for both refusal and delay checks. The observation does not log slot values.

[49dc9b1](https://github.com/ticoteam/runner-rust/actions/runs/52387023551) passed both same-slot checks. I expected a change of conversation alone to produce a separate slot. The database showed the same slot twice. The [scope rule](../src/continuity.rs) gives this bot one public session by default. The follow-up tests cover both policies. With task sessions and no task id, the new conversation must have a different slot and start immediately. With the default bot session the second conversation must share the slot and wait for confirmation.

A slow claim could satisfy the time between starts by itself. The [owned child check](../src/turn/process.rs) also polls the actual keeper using the real child's completion watch under paused time. At the six-second diagnostic the same slot must still be pending and an unrelated slot ready. Confirmation must then release the same slot.

## Limits

- No real child refuses to be reaped here. The pending control delays the wait. An uninterruptible child remains unproved.
- `finish_exit` keeps its own shorter limits. If its wait fails or times out, the attempt still ends with that error and no cleanup report.
- An attempt that returns early with an error drops its worker as before. Tokio then cleans up without a report.
- If the runner exits while a cleanup is pending, the stopped child is left to the operating system.
- A successful reap does not run the leftover process sweep described in [turn_sweep.md](turn_sweep.md). That still needs a real process table.
- The pin asks the server to terminate and allows a grace period before force. This runner still stops it at once.
- The pin's `a_kept_app_servers_plan_home_stays_through_its_sweep_and_an_unconfirmed_stop` is not covered. Codex workers here have no plan home.
