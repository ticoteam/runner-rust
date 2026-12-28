# Finishing an answer after lease loss

The [pinned driver tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L1759-L1861) cover an answer queued at renewal refusal, an answer arriving after an input poll and an incomplete answer. The [read window](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L82-L88) lasts ten seconds in the executable and half a second in the reference unit tests. The [driver](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L433-L469) starts that window once. Process exit alone does not establish that the reader has drained the pipe.

## Decisions

An ordinary running turn can still finish when a renewal, inputs poll or goal read reports a stale lease. Stop asking for work, keep reading the current answer and allow the hub to accept its events and result. Preserve the provider's terminal outcome if it arrives in time. A partial answer remains in the event log when time expires. The drive error supplies the diagnostic. The [outer turn](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L1014) retains its [initial interrupted outcome and empty reply](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute.rs#L420-L438) on this error. It [serializes the result](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2092-L2108) and [flushes events before completion](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2297-L2329).

The prior rewrite cancelled the whole attempt on a renewal loss, ignored input poll errors and propagated a goal monitor loss out of the drive. Those paths could discard a valid final answer or keep polling a stale attempt. A refusal of the event upload or final result remains a separate delivery decision. A stop instruction with a reason also has a separate interruption path.

## Synthetic evidence

[The integration tests](../tests/buffered_finish.rs) run the development CLI against a loopback hub in an empty temporary directory. A fake Codex turn emits a first delta and waits for a marker in its working directory. The hub waits to see that delta before returning HTTP 409 with `stale_lease`. The test holds the final frames for another 1.8 seconds to expose late polling. Every case checks sequential events, exactly one refusal at the intended endpoint, only event uploads followed by one keyed completion after refusal, the last sequence and the accepted SQLite phase and acknowledgement.

| Test | Additional observations | Hosted outcome |
| --- | --- | --- |
| `refused_renewal_keeps_the_answer_without_more_goal_or_input_reads` | An active goal was read before renewal loss. One final message and the completed reply survive. | [Passed](https://github.com/ticoteam/runner-rust/actions/runs/52315989421) |
| `refused_inputs_stop_polling_and_renewal_while_output_drains` | The input poll loses the lease before the next renewal. The reply still completes. | [Passed](https://github.com/ticoteam/runner-rust/actions/runs/52315989421) |
| `refused_goal_read_keeps_the_answer` | A stale goal monitor response starts the same bounded read. | [Passed](https://github.com/ticoteam/runner-rust/actions/runs/52315989421) |
| `partial_output_alone_expires_and_reports_the_loss` | No marker is released. The hub receives an expiry diagnostic, no final message and an interrupted completion with empty text after at least ten seconds. The test bounds the process wait at sixteen seconds after refusal. | [Passed](https://github.com/ticoteam/runner-rust/actions/runs/52315989421) |

Run `cargo test --locked --test buffered_finish` on a trusted public GitHub-hosted worker through the coordinated workflow. These are real elapsed-time checks. They use synthetic traffic and exercise the rewrite only.

## Remaining gaps

The marker orders delivery after refusal. It does not reproduce an operating system sleep, an entire answer already in the pipe before wake, an exited child with delayed reader delivery, or a terminal frame exactly at expiry. The schedules do not force a control request and terminal frame to become ready together. They do not establish behavior under blocked uploads, active goal expiry, capacity retry, simultaneous stop or drain, carried inputs, late tool requests or provider reuse. The fake Codex frames leave Claude, Pi, Antigravity and voice coverage open here. No production feature removal is proposed.

## Development record

One delegated agent handled this comparison and test, with runtime and provider changes by the coordinator. There was no nested delegation. Exact start time is unknown. The first recorded checkpoint was 2026-12-28 14:15:54 UTC during fixture design. The four schedules were drafted by 14:17:57 UTC. At 14:18:57 UTC the timeout expectation was corrected after tracing the outer settlement path. The test uses the CLI because the synthetic provider is launched from the current executable. Local compilation and verification were excluded. First compile, hosted results, retries and finish are tracked centrally. Model time, waits, token counts, cache breakdown and cost are unknown here.
