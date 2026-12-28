# Codex follow-ups at interruption

[Two pinned tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L5770-L5875)
ask what happens to a follow-up when the provider accepted a steer and the
turn ends before the usual read receipt. The rewrite exercises this through
[the managed executable](../tests/cut_steer.rs), a temporary shared database,
a synthetic Codex child and a loopback hub.

## Test conditions

Each run claims one task. The hub returns the same message `m-late` on
every input poll. A read-only SQLite connection waits for the corresponding
`inputs.phase` to reach `steered`. An acknowledgment or completion observed
while waiting fails the test. Each scenario has a 20 second deadline.

Both tests exercise both ways of interrupting the turn.

* The stop case sends SIGTERM and SIGINT to the disposable runner's PID.
  Distinct signals let the two installed listeners observe both requests
  even if the first one is still pending.
* The drain case sends a capacity event on the runner's event stream. The
  hub answers the next heartbeat with a draining burst lease with no time
  left. The test requires exactly one such reply.

The reference calls the shutdown handler twice or backdates a drain.
The executable launches its built-in provider by reusing its own process
image, so these tests use the actual runner command and external controls.
The burst case exercises the supervisor's expired lease path. Update timer
expiry, the first stop's grace period and repeated identical signals remain
separate concerns.

## Expected evidence

| Test and child fixture | During interruption | Final input phase | Input acknowledgments | Completion |
| --- | --- | --- | ---: | --- |
| `unread_follow_up_survives_either_cut_without_ack`, `cut-unread` | No read receipt | `carried` | 0 | `interrupted`, with `undelivered` equal to `["m-late"]` |
| `late_record_during_either_cut_acks_once_without_resteering`, `cut-late` | A matching user message appears after the interrupt | `applied` | 1 | `interrupted`, with `undelivered` absent |

Each of the four runs must produce a single `/started` request, capture and
completion. The late acknowledgment must carry the key
`input-ack:a-cut:m-late`. The entire posted completion must equal the
synced SQLite row. With `config.capture_stream` set to `on`, the test
also reads the in-memory redacted capture as newline-delimited JSON.
It requires exactly one Codex attachment, one turn start, one steer, one
interrupt, the expected read receipt and one end in order. A truncated
capture fails. This measures provider protocol activity within the turn.
It cannot establish behavior after a crash or a lost acknowledgment.

The target is Unix-only. Non-Unix signal handling, live providers and the
reference implementation itself are outside this test run.

## Work record

Assignment 95 used the same delegated contributor as assignment 93, with
no nested agents. First clock observation 2026-12-28 15:17:53 UTC. Test
handoff at 15:20 UTC. No local build, formatting, lint or test ran.
Hosted results are pending at handoff. Exact start, first compile,
first turn, model time, waits, token categories and cost are unknown.

## Hosted result at 88d0a14

The cases above passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Ubuntu and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) on 2026-12-28. Platform-specific checks apply only on their configured hosts.

## Acknowledgment and batch order

At 563bd28 [the x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52326401982) and [both ARM suites](https://github.com/ticoteam/runner-rust/actions/runs/52326402013) also exercised the late read with an absent route and a transient error. A 404 ends the request. A single 503 gives two posts with the same key and empty JSON object. Neither case changes the one-steer count.

The next iteration adds a [managed batch](../tests/runner.rs). The child reads the first input and refuses the second. A repeated copy of the second input has a different body. The child fails if the third ID overtakes the refusal, if the earlier read or duplicate appears in the second prompt, or if either remaining message appears out of order or more than once. The hub requires one acknowledgment for each distinct ID and exactly two active turns. The driver preserves response order. The pin collects carried messages in key order. The independent follow-up prompt includes the sender and warns that message text is untrusted. Its wording differs from the pin. A provider reply can time out after 120 seconds. In-flight writes and missing replies remain ambiguous across abrupt death.

The iteration passed [x64 verification at c1fbcea](https://github.com/ticoteam/runner-rust/actions/runs/52327517825). The Rust cases also passed the [ARM suites](https://github.com/ticoteam/runner-rust/actions/runs/52327517747). Offline report controls run only in x64 verification.

## Update while a second request is unanswered

The new case `unanswered_second_poll_preserves_the_accepted_steer_across_update` delivers one message in the first input response. The second request stays open without a response. The controller waits for both that held request and the durable steered phase before advertising a release on the event stream. This uses a one-second local update limit. The test requires a completion between 950 ms and five seconds after the held poll and one simulated update. The existing message, capture, acknowledgement and durable completion checks apply to both provider behaviors. This interval includes the controller's time to observe both conditions. It differs from the [release-to-interrupt timing](drain_pending.md).
