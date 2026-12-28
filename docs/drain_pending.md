# Update drain during an unanswered input poll

Assignment 114 began at 16:07 UTC on 2026-12-28. One delegated contributor
reviewed the pinned [resumable case](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L5654-L5761)
and [three review cases](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L7460-L7585).
The [managed CLI regression](../tests/drain_pending.rs) was ready at 16:11 UTC.
Documentation followed at 16:12 UTC. Hosted results were pending at handoff.

## What the test observes

Each case starts a development runner in a separate temporary store with
one slot, a 60-second lease and a one-second local
`integrations.follow.drain_timeout_seconds` setting. The loopback hub
advertises `runner_drain`, `planned_drain`, `attempt_thread` and `run_session`.
Its desired response omits the version so a refresh preserves the SSE target.

The hub answers early polls normally. It waits for the uploaded nonfinal
Claude message “Unfinished report” before withholding an input POST. With
that request unanswered, it sends a runner SSE ready event naming release
`next`. The runner must deliver a single interrupted completion with the
last acknowledged sequence number before the hub accepts the synthetic
update. The held handler never sends a response. The runner may abandon
the request during cancellation.

The test enables `capture_stream` and checks the child exchange in order.
After the outgoing user frame, Claude echoes it and sends init and an
assistant frame. The runner sends one control request and receives a
control response. The [fake child](../src/synthetic.rs) checks that the
request specifies an interrupt. The capture masks IDs and message text,
so the hub separately observes the partial text and the primary thread
reported through the start and thread receipts.

| Case | Expected completion and durable state |
| --- | --- |
| Normal Claude | Empty text, a drain status event and `yielded=true`. The confirmed primary remains in the settled binding with its interruption flag set. |
| Fresh beside a saved primary | A successful seed turn first saves a Claude session. A new runner uses the same configuration and a different thread. The original thread and its clean interruption flag survive. |
| Codex limit followed by Claude | Capture shows both children in order. Completion identifies the limited primary and Claude fallback. This jobless chat retains no side binding. |
| Stateless Claude | The binding table remains empty. |

All three review cases require a review diagnostic matching the completion
text and no yield indication. The fresh case uses the same synthetic case
for both turns because the fixture name participates in session identity.
The seed prompt ends in “Seed prior session” and completes without a drain.

## Timing evidence

On a trusted revision of the public repository, the targeted command for a
standard GitHub-hosted Ubuntu 24.04 x64 worker is
`DRAIN_METRICS="$RUNNER_TEMP/drain.json" cargo test --locked --test drain_pending`.
The one test runs the cases serially and writes a JSON array only after
all four pass. Each row includes the case, `cap_ms`, `http_read_timeout_ms`
and the following relative intervals in microseconds.

| Field | Measurement |
| --- | --- |
| `input_to_release_us` | Monotonic time from the held poll handler to the hub returning the SSE frame |
| `release_to_interrupt_us` | Wall time from the SSE frame to receipt of the interrupt by the child |
| `release_to_complete_us` | Monotonic time from the SSE frame to receipt of the completion by the hub |
| `release_to_complete_wall_us` | Wall time over the same completion interval |
| `input_to_complete_us` | Monotonic time from the held poll to receipt of the completion |

The hub opens the empty child observer before releasing the SSE frame and
keeps that file descriptor through workspace cleanup. The child records
its wall-clock timestamp before acknowledging the interrupt. The observer
stays private. Only relative times and the fixed case labels enter the
artifact. The completion clocks must agree within 50 ms. The interrupt
must arrive at least 950 ms and less than 3.5 seconds after the hint and
no later than completion. Completion must take less than five seconds
from the hint and less than the ten-second [HTTP read timeout](../src/hub.rs)
from the input poll. Those bounds include loopback and scheduling delays.
The 16-second process watchdog only bounds failed runs.

## Limits

The resumable case uses Claude in place of the pinned Pi fixture. The
fallback follows an observed Codex limit in place of a held Pi login.
The review and yield notices use local wording. The test does not check
exact pinned notice text, goal state, later continuation, preservation
of arbitrary workspace edits, a missing interrupt acknowledgment, or a
real update. It measures one synthetic run per case with capture enabled.
No baseline timing or distribution follows from these samples.

No nested agents, local checks, builds or live services were used. Hosted
validation, retries and first compile time belong to the coordinated run
log. Separate model and wait time, cache reads, cache writes, uncached
input, output and cost are unknown.

## Hosted observations at 1dd1274

[Ubuntu x64 run 52334017254](https://github.com/ticoteam/runner-rust/actions/runs/52334017254) passed all 655 tests on 2026-12-28. One sample per case from the [timing artifact](results/update-drain-52334017254.json) follows. The timer starts at release emission. The input poll started 104–149 microseconds earlier and received no answer. The child recorded interrupt receipt with its own wall clock. The hub recorded completion arrival with a monotonic clock. Wall and monotonic completion intervals agreed within one microsecond.

| Session | Interrupt ms | Completion ms | Observed result |
| --- | ---: | ---: | --- |
| Recoverable primary | 1001.150 | 1008.451 | Yielded, confirmed primary saved |
| Fresh beside saved | 1001.349 | 1008.500 | Review, previous binding unchanged |
| Acted fallback | 1002.431 | 1637.525 | Review, no retained Claude side binding |
| Stateless | 1001.616 | 1008.594 | Review, no binding |

All four interruptions arrived near the 1,000 ms cap. All four completions arrived before the ordinary 10,000 ms request timeout. The extra 635 ms between interrupt and completion on fallback has no phase attribution in this sample. This run does not establish a latency distribution.

The supervisor previously ignored the update override in the running-turn clock. The driver also awaited an outstanding poll even after the cap. The new clock applies the local override to both kinds of update deadline. The terminal read consumes a ready response first and can abandon a pending request at drain or lease loss. The pause-clock case covers both poll states. The separate [post-stop regression](../tests/runner.rs) passed in [74c600c](https://github.com/ticoteam/runner-rust/actions/runs/52333040534). A late human message was persisted as carried without acknowledgment or a second prompt.

## Follow-up restart probe

The next revision extends the normal case with a second managed runner on the same temporary store. During the held poll the hub writes a small binary draft into the active workspace. The synthetic Claude child reads the adapter's final session argument, requires a nonempty interrupt marker on resume and returns a distinct answer. The test checks the thread, completed reply, resumed session classification, cleared interruption bit, single workspace and exact draft bytes. This extension postdates the timing table. No timing of the restart is included there.
