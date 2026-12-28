# Completion recovery in a running supervisor

## Reference behavior

The [pinned command](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/main.rs#L559-L560) allows one retry. Its [client](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/client.rs#L370-L376) waits one second plus less than 200 ms of jitter for that retry. Two HTTP 503 replies exhaust the request budget. The [worker](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2302-L2368) has already saved the result and flushed its events. The [supervisor](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1847-L1877) processes the worker error and frees capacity to claim more work.

[Recovery](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L598-L688) runs at [startup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1724) and at the [end of successful maintenance](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1072-L1184), including quiet passes that skip posting an unchanged heartbeat. [Scheduling](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1897-L1924) normally allows a pass every 15 seconds and responds to earlier hints. Recovery skips active attempts, flushes outstanding events and resends each saved result under `complete:{id}`. Success marks it synced. A permanent refusal keeps local history. A transient failure leaves the result eligible for another pass.

## Synthetic regression

[The integration tests](../tests/settlement_recovery.rs) use a fresh temporary directory, one invocation of the development command `run` per case, a loopback hub and synthetic data. Both require exactly three identical request bodies and keys, an intervening heartbeat after the second 503, and a contiguous sequence uploaded once before the first completion. The hub requests shutdown via a restart reply after an empty claim. No test launches a replacement process.

| Test | Schedule and additional checks | Result |
| --- | --- | --- |
| `startup_completion_survives_two_unavailable_responses` | Seed an unacknowledged event and pending reply. Both failures precede the first heartbeat. The saved reply moves to done without starting a provider. | Passed |
| `heartbeat_retries_deferred_completion_while_another_turn_is_active` | Give two synthetic Pi turns distinct lanes and one slot. Hold the second completion and signal a capacity change over the event stream. The first result must replay while the second is outstanding. Each turn starts once, the second posts once and both SQLite rows end synced. | Passed |

The existing [one-shot restart case](../tests/runner.rs) covers a separate process boundary. Here, holding the second receipt until the first replay makes overlap observable without relying on a sleep. The tests compare raw bytes within the rewrite. They do not compare timestamps or payloads across implementations.

## Limits and work record

The startup fixture seeds a native journal directly. It does not simulate a process kill, an imported database or an active lease. The schedules leave prolonged outages, a failed maintenance request, quiet maintenance without a posted heartbeat, competing deferred results, permanent refusal during replay and replay interrupted by shutdown untested here. They measure neither retry latency nor throughput.

One delegated contributor began reference review at 14:50 UTC on 2026-12-28. Tests and notes reached review at 14:53 UTC. The coordinator owns the implementation and hosted verification, including first compile, run links, retries and outcomes. No local build, test, lint or formatter ran. Model time, token counts, cache use and cost are unknown.

At fff8bce the [hosted x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) passed, including these cases. [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52321809249) passed their platform suites. Linux-only cases do not run on macOS.
