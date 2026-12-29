# Restart during start admission

Assignment 127 began at 16:40 UTC on 2026-12-28. One delegated contributor
reviewed the pinned [in-flight start decision](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L701-L738)
and [initial and renewed reservation waits](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L5899-L5967).
The [managed CLI test](../tests/drain_start.rs) was ready at 16:43 UTC.
Documentation followed at 16:44 UTC. Hosted validation was pending at handoff.

## Two simultaneous attempts

Each run uses a fresh temporary store, a loopback Axum hub and two synthetic
human requests on separate bots. The managed supervisor has two slots. The
primary gets a reservation and posts `/started`. The peer has an outstanding
`/start-place` that the hub never answers. Only when both requests are
pending does the hub send an SSE runner event with kind `capacity`. It
answers the resulting heartbeat with `restart: true`.

The peer's `/complete` request proves the supervisor processed the restart.
Only then does the hub answer the primary's `/started`. The hub keeps the SSE
stream open and delays the peer's completion receipt until the primary posts
its own completion. This prevents a disconnect or the peer's exit from
waking the supervisor to rescue a missed drain after a refusal.

| Primary decision | Peer request held open | Expected result |
| --- | --- | --- |
| HTTP 200 with `started: true` | Initial reservation | Peer yields. Primary launches cold Claude, sends one prompt and completes with “Synthetic reply”. |
| HTTP 409 with `start_wait` | Renewed reservation after a grant and an earlier `/started` refusal | Both yield. Primary never asks for another reservation. Peer never posts a second start. |

The test checks the ordered admission requests, contiguous event sequences,
one completion per attempt, the acknowledged sequence and the saved
completion in the synced SQLite row. Each handback must have one planned
drain status event, empty text, an interrupted outcome and `yielded: true`.
The temporary flight records must show acknowledgment, child launch and
Claude initialization only for the accepted attempt. Its masked capture
must show exactly one provider start and one outgoing user prompt.

## Timing and reproduction

On a trusted revision on a standard GitHub-hosted Ubuntu 24.04 x64 worker,
run `DRAIN_START_METRICS="$RUNNER_TEMP/drain-start.json" cargo test --locked --test drain_start`.
The test runs both schedules serially. After both pass it writes two rows
identified by `primary_status` and `peer_place`. The hub uses monotonic
timestamps for each interval. Response times mark the hub releasing a
response. Completion times mark arrival of the POST before its receipt.

| Field | Interval in microseconds |
| --- | --- |
| `notice_to_restart_us` | Capacity event to restart heartbeat response |
| `restart_to_peer_complete_us` | Restart response to peer handback |
| `place_to_peer_complete_us` | Unanswered reservation request to peer handback |
| `started_to_decision_us` | Primary start request to release of its decision |
| `decision_to_primary_complete_us` | Start decision to primary completion |

The peer must return within five seconds of the restart response. Both
completions must arrive less than ten seconds after their respective held
requests, before the ordinary [HTTP deadline](../src/hub.rs). The primary
wait in the second schedule includes the peer's normal retry delay. A
14-second watchdog bounds each CLI invocation.

## Limits

Cold Claude knows the thread ID before it launches. In the pinned Pi test
the renewed wait already has a child. These cases cover the unallocated
boundary and leave that allocated path open. Launch evidence comes from
the runner's own instrumentation. The hub observes handbacks externally
and does not inspect the pinned internal drain progress counter. This
fixture exercises a heartbeat restart, leaving signal shutdown, lease
loss during admission and a permanently unanswered `/started` untested here.
One sample per schedule cannot establish a latency distribution.

No nested agents, local checks, builds or live services were used. First
compile, hosted validation and retries belong to the coordinated run log.
Separate model and wait time, cache reads and writes, uncached input,
output and cost are unknown.

## Hosted results on 2026-12-28

[0598cbc x64](https://github.com/ticoteam/runner-rust/actions/runs/52340546517) passed both schedules. The initial-place peer returned 5.383 ms after the restart and the accepted primary completed 19.415 ms after its decision. The renewed-place peer returned in 5.972 ms and the refused primary completed 5.244 ms after its decision. The second decision was outstanding for 1,013.728 ms. See the [two raw samples in microseconds](results/start-drain-52340546517.json). An unrelated Claude replay failed the overall run. These are individual observations from the synthetic hub.
