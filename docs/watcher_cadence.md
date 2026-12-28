# Managed watcher timing and diagnostics

Assignment 102 extends the [fixture workers](watchers.md). The comparison is against the [pinned watcher scheduler and completion handling](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/watchers.rs#L522-L780).

The previous worker discarded a deadline when a finished watcher disappeared from an assignment. Restoring the same bot and name could then start an early run. The worker now keeps unexpired deadlines even through an empty assignment. It sets the deadline when it queues the run. A watcher still waiting for a slot or a report occupies its name across missed intervals. Once the run ends, the first eligible tick can start a single overdue run and sets a fresh deadline from that tick. A heartbeat drains completed tasks before admitting work so it can observe the previous result even when it wins the race with the completion handler.

Each bot and watcher name has its own last diagnostic. Repeated identical failures are quiet until the message changes or a successful run clears it. A rejected report takes precedence over the child exit status. After acceptance, a timeout takes precedence over the signal, and a nonzero exit includes at most the last 300 characters of the redacted fixture log. Grant and report errors use numeric HTTP status when available. The runner omits response bodies, URLs, paths and error chains. Cancelling a task at shutdown releases its name without logging a failure.

## Evidence

| Case | What it checks | Result |
| --- | --- | --- |
| `queued_run_survives_missed_intervals_without_catchup` in `src/services/watchers/process.rs` | With Tokio time paused, hold every permit for 180 simulated seconds. A 60-second watcher stays queued once. Release the slots and end the run with invalid synthetic cursor data. Repeated ticks start one overdue run. Remove and restore the assignment, then check the 59 and 60 second boundaries. | Pending hosted CI |
| `diagnostics_are_per_watcher_until_recovery_or_change` in the same module | First occurrence, duplicate, same name under a different bot, changed failure, recovery and recurrence | Pending hosted CI |
| `refused_cursor_replays_across_restarts_even_on_nonzero_exit` in `tests/watcher_workers.rs` | The executable reports only the refusal on HTTP 503, then prints status 3 and the redacted log for each accepted run. | Pending hosted CI |
| `three_workers_allow_claims_and_drain_before_once_exits` in the same integration test | Only the timed-out fixture emits a diagnostic. The other workers complete quietly. | Pending hosted CI |

## Limits

Deadlines and last errors are process-local, as in the pin. Existing cursor persistence is unchanged. For bounded retention, an absent watcher loses its diagnostic once both its deadline and active run have ended. The pin can remember an error across a longer absence. Local errors share a generic message, so some distinct failures can be suppressed together. The supplied-result replay path and invalid declaration handling are unchanged. The clock test exercises queue delay and serialized ticks concurrent with a worker. It does not measure a slow repository scan, prove elapsed wall time under load, or run a child for three minutes. The fixed children, loopback hub and remaining exclusions in [watcher workers](watchers.md) still apply.

One subagent worked on this slice with no nested agents. The first recorded time was 2026-12-28 15:36:35 UTC after the project rules were read. The code and test handoff was complete by 15:40:21 UTC. Exact start, usage and cost are unknown. No local builds, formatting or checks were run. The coordinator tracks hosted verification and first successful execution.
