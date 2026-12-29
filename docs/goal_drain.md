# Codex goals across update drains

Assignment 118 covers the pinned
[`drain_keeps_a_native_goal_active_for_its_continuation`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L2450-L2486)
case. The reference reaches its stop deadline with an active goal, yields
an interrupted attempt and leaves the original goal untouched. Its
[task start](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute.rs#L932-L959)
records the revision after native startup. A later turn checks the
[revision for that thread](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/goals.rs#L233-L251).

## Behavior

The prior local interrupted proposal discarded all prompt state. A resumed
task therefore reissued the same native set. Also, while the driver waited
for the interrupt acknowledgment, the adapter could forward a provider
pause or clear as a new judgment about the goal.

On a safe drain, [the driver](../src/turn.rs) asks the
[goal adapter](../src/native_goals.rs) to freeze an active managed Codex
goal before interrupting. A pending read cannot take ownership away after
the drain is visible. A reported lease loss still wins. A late provider
goal notification during the interrupt grace period produces no goal
event. The driver sends no pause, clear or continuation prompt.

A confirmed thread with a started turn or a completed turn awaiting an
autonomous continuation can yield its native task receipt. The set must
have returned successfully, or a previously accepted receipt must match
the thread, goal and revision. An unanswered set, a refused set and a
terminal goal do not qualify. The [continuity proposal](../src/continuity.rs)
stores just that digest in a fresh prompt state. A switched thread cannot
inherit it. The cursor stays at its prior value, the interruption marker
is set, and the prompt and context must be supplied afresh. The hub must
accept the completion before the proposal becomes reusable.

## Tests and outcomes

All three tests await the coordinated public GitHub-hosted run. On a
trusted revision, use `cargo test --locked --test goal_drain` and
`cargo test --locked --lib drain` on Ubuntu 24.04 x64.

| Test | Evidence sought |
| --- | --- |
| [`repeated_updates_yield_the_same_active_goal_until_the_continuation_finishes`](../tests/goal_drain.rs) | Four managed processes share a temporary store. The first two drain during an autonomous turn. The third completes the same goal. The fourth sets a changed revision. |
| [`only_an_established_running_goal_survives_a_drain`](../src/native_goals.rs) | Unanswered set with a stray start, refusal, pending task start, drain between turns, and terminal judgment before cutoff |
| [`a_rejected_drain_cannot_commit_a_new_goal_receipt_or_cursor`](../src/continuity.rs) | Rejection retains the prior receipt and cursor. Acceptance on a replacement thread discards the stale receipt. |

The managed case waits for both the uploaded continuation message and
an unanswered goal GET before releasing an SSE update hint. The hub
checks ordered sequences through completion and accepts a simulated
update only after completion. The local cap is one second. The test
allows 950 ms to under five seconds from hint to completion and gives
the process a 16-second watchdog. This bound checks responsiveness
during a stalled read. It supplies no latency distribution.

The [fake provider](../src/synthetic.rs) checks that the interrupt targets
its current autonomous turn and sends both blocked and cleared notifications
before acknowledging. The [capture](../src/turn/capture.rs) recognizes four
fixed goal method names and omits the objective and goal contents. The
test checks the ordered exchange and the settled binding after each run.
The first attempt uploads its initial active judgment. The second uploads
no goal row, matching the reference cutoff. The third uploads only met.
The changed revision uploads active and met. No drain emits a terminal
judgment, limit or capacity continuation.

## Limits and record

This schedule uses a managed update with a short override. The pinned
test advances a stop deadline directly. The local supervisor routes both
through the same drain signal. A real provider, real update, abrupt crash
during settlement, a lost lease coinciding with the cap, or a late
autonomous restart after process exit remain unproved. The adapter assumes
that a blocked or cleared notification received during interrupt handling
must not alter the hub goal. The synthetic provider cannot establish how a
real app server persists its own goal across such an interruption. The
local receipt remains conditional on hub acceptance. Other interruptions
can still repeat a set. No feature removal is proposed.

One delegated contributor worked on this assignment without nested
delegation. The first recorded source review was 2026-12-28 16:21:08 UTC.
The exact start is unknown. The managed scenario was drafted by 16:24:44
UTC and the adapter and transaction cases by 16:26:06 UTC. No local
build, test, lint or formatting run was performed. First compile,
first working turn, retries, hosted results and final completion belong
to the coordinator's run log. Separate model and wait time, cache reads
and writes, uncached input, output and cost are unknown.
