# Pi input delivery and extension requests

Assignment 101 examined [Pi RPC handling](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L1277-L1386),
[late steering](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L1990-L2053)
and [input acknowledgement](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/stream.rs#L291-L370)
at the comparison pin. All inputs here are synthetic.

The driver previously acknowledged a Pi input as soon as it wrote the request.
A rejection could then leave an input missing from both the provider and the hub.
The adapter now keeps one person's input ID, text and RPC ID until Pi answers.
Context restoration has its own ID. A matching success during a live turn records
delivery. A rejected request fails the turn and leaves the input unacknowledged.
Stop retains control of the clear and abort sequence during interruption.

When the turn settles ahead of a steer response, the adapter holds the process
until it resolves the outstanding request. A late success triggers one identified
`clear_queue`. If the returned steering list contains the text or is missing,
the driver can carry the input. If a valid list omits the text, the adapter
records delivery. The next turn cannot start in this interval. This intentionally
serializes the race that the pin also handles across concurrent callers. It may
delay reuse. While a turn is still running, the latest nonempty queue snapshot
continues in steering then follow-up order. An empty snapshot clears prior work.

An extension can wait on a dialog while the process has no active turn.
The adapter and parked pipe reader share the same cancellation response for
input, select, editor and confirm. Notifications receive no reply.

## Synthetic coverage

| Target | Observable checks |
| --- | --- |
| `providers::pi::tests` | Person and restore acknowledgements remain distinct. A handled prompt counts as accepted without confirming the session. Empty, matching, unrelated, non-array and missing steering lists resolve delivery by ID. |
| `tests/pi_settlement.rs` | Ordered request, settlement, late acknowledgement, clear, carry and stale replies. Idle and pending dialogs. Explicit rejection before or after settlement. Stop during rejection. Latest queue snapshot, duplicate entries and JSON value conversion. |
| Existing `tests/extra_frames.rs` | Re-prompt once, ignore stale Stop response after reuse, manual compaction and active dialogs. |

The new tests exercise adapter behavior. Hub acknowledgement, parked pipe I/O,
process retirement, timeout, restart and simultaneous Stop schedules require
driver-level coverage. The pin gives each ask its own timeout. The driver's
deadline for this operation can include both requests. A timeout must leave
delivery uncertain. No claim of complete timing or platform parity is made.

## Record

One subagent worked on this slice with no delegates. On 2026-12-28 the first
clock observation was 15:30:20 UTC during inspection. The initial implementation
and seven new tests were written by 15:33:55 UTC. Exact start, model time,
usage, cost and first compile are unknown here. One edit retried after a patch
context mismatch. Checks are pending the coordinated GitHub-hosted run.
No local build, test, lint or formatting command ran for this assignment.

The managed case in [runner.rs](../tests/runner.rs) crosses a synthetic child response with an early settlement. A returned queue item needs one more prompt, an empty queue leaves the original answer intact, and an explicit rejection must fail with no acknowledgment. The first two cases expect exactly one acknowledgment. A separate [parked pipe](../tests/parked_protocol.rs) checks that a dialog gets a cancellation while no turn owns the process. The comparison barrier fixtures now check the release text at the end of a sender-aware follow-up instead of matching the whole prompt.

The iteration passed [x64 verification at c1fbcea](https://github.com/ticoteam/runner-rust/actions/runs/52327517825). The Rust cases also passed the [ARM suites](https://github.com/ticoteam/runner-rust/actions/runs/52327517747). Offline report controls run only in x64 verification.
