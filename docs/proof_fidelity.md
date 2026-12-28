# Evidence behind the EveryState traces

The comparison uses the public [CodexReleaseHost](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/formal/CodexReleaseHost.tla) and [RunnerUpdateDrain](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/formal/RunnerUpdateDrain.tla) models. The scripts in [tests/schedules.rs](../tests/schedules.rs) select interleavings. Each row records state after one action, starting with a row for the initial state. The existing filenames and state projection are unchanged.

## Release schedules

Each process runs the development executable's synthetic Codex mode with an empty inherited environment. The test sends the provider adapter's requests over stdin, feeds stdout lines back to the adapter and checks the matching interrupt response and terminal events. A second turn uses the original thread even when the keeper has no process to offer.

| Schedule | Observation |
| --- | --- |
| `handoff` | The keeper returns the live first process. Its adapter completes a second turn. |
| `lost-before-release` | A lost lease prevents parking. The caller stops and reaps the refused child before a fresh process resumes. |
| `lost-kept` | A late resolution of the first ticket leaves the second attempt's parked process and owner intact. |
| `lost-after-park` | Resolution returns the first attempt's child for termination. The second attempt resumes in a fresh process. |
| `turn-running` | A started turn with no completion is refused. |
| `interrupt-ends` | After acknowledgment, the interrupted turn completes before parking. EveryState allows one hidden `TurnEnds1` action here. |
| `interrupt-timeout` | Acknowledgment arrives but no next frame arrives within two seconds. The keeper refuses the still-interrupted turn. |

The adapter supplies the first turn's phase. Its last value persists across process reuse or termination. A watch channel supplies lease loss. The first attempt's control position follows possession of the session, refusal or ticket. The second attempt's state follows its active or parked session. The keeper entry carries the last attempt to start a turn. Polling the child before and after a late resolution detects loss or replacement of the second attempt's entry. The killed set grows only after an unsuccessful exit and a completed wait. Final cleanup closes stdin and waits for the surviving process outside the trace.

This harness controls the order of calls to the adapter and keeper. It does not exercise the supervisor's lease transport, the turn driver's eligibility decision, or the scheduler under arbitrary concurrency. The timeout belongs to the harness. The interrupt acknowledgment is checked separately because the adapter marks interruption when it issues the request.

## Update schedules

The follower receives the model's fixed input of a newer release. An outstanding observation spans the two decision steps. The harness counts observations, records whether a poll or drain is in flight and reads the follower's state and launch counter. Pending and running are projections of its single state enum. A launch starts a pipe reader with an empty inherited environment. Polling that child tests whether the simulated update remains alive. The claim violation flag records permission to claim while that child is alive. No claim is sent over the network.

| Schedule | Observation |
| --- | --- |
| `normal` | Repeated idle checks and a new decision while the simulated update runs allow only one launch. |
| `decide-race` | A decision started before launch finishes after launch. Its stale observation must leave the update running. |
| `drain` | A busy check blocks claims and the deferred update leaves no updater process. |

The follower has no distinct verdict field. Its generation also advances on deferral, while the model's epoch stays fixed on that action. The trace omits `epoch`, `dEpoch` and `dVerdict`. These schedules cannot establish equality of hidden state or cover a launch during a drain. A pipe reader models an unfinished operation only. The supervisor's loopback request, installer behavior and process replacement are outside these traces.

## Verification and accounting

Use the trusted GitHub-hosted verification job and inspect both the Rust schedule tests and [scripts/proof.py](../scripts/proof.py). The latter checks conformance, individual broken-model controls and the rejected update race. A trace file alone gives no EveryState verdict.

One delegated contributor worked on this change on 2026-12-28 UTC. Work started at 12:34:35, the implementation was handed off for centralized checks by 12:38:17 and documentation finished at 12:38:50. There were no nested contributors or local check attempts. Compilation, test and proof results remain pending at handoff. Model time, wait time, cache reads, cache writes, uncached input, output and cost are unknown.
