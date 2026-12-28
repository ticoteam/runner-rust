# Matched Pi streaming comparison

This branch contains the shared workload for the three independent Tico runner rewrites. It uses disposable workspaces, loopback HTTP and a synthetic Python Pi peer. All builds and trials run on GitHub-hosted Ubuntu 24.04 x64.

## Development check with tool events and a lost receipt

The current pilot pins Rust [89ceefc](https://github.com/ticoteam/runner-rust/tree/89ceefc84c17dd908f444feb46dcc50cbea43b1c) and Blood [05318ae](https://github.com/ticoteam/runner-blood/tree/05318ae520a95f45fcc2d8c72499b44e6f3fa1bc). It exercises three scenarios with 1, 10 and 30 actual Pi peer processes per build. Each trial gets a fresh directory and loopback hub.

1. Deliver 2,000 text fragments per turn at 10 ms intervals.
2. Repeat with tool start and end frames after fragments 400, 800, 1,200 and 1,600. Check both tool name fields, phase and precise position in the text, including across joined fragments.
3. Repeat the second scenario, storing the first batch with a tool per turn and closing the HTTP connection before replying. Require the next upload to replay the stored prefix. The same range key must retain the exact request bytes. Count extensions with new keys separately. Only new rows enter the logical stream. Verify all text, final replies, sequence numbers, and exactly one start and completion per turn.

Tool latency runs from the peer's monotonic timestamp just before writing the frame to the first parsed upload containing the event. Retry time starts at that original receipt and ends when the hub parses the retry. A lost receipt is deliberately injected once for each turn in scenario 3. These runs test correctness under a specific schedule. A single pilot does not establish a performance ranking.

## Reproduce the earlier text study

The [three-way workflow](https://github.com/ticoteam/runner-rattle/blob/1ec8f6a/.github/workflows/common-pi.yml) lives with the checked Rattle toolchain cache. Maintainers can rerun the [balanced study](https://github.com/ticoteam/runner-rattle/actions/runs/52364548417) on its trusted revision while the pinned compiler cache is available. The [bootstrap workflow](https://github.com/ticoteam/runner-rattle/actions/runs/52283973220) documents how the compiler was produced. The workflow verifies its digest before building the optimized application. The [two-way pilot workflow](.github/workflows/common-pi.yml) exercises Rust and Blood independently of the compiler cache.

| Build | Revision | Peer setup |
|---|---|---|
| Rust | [6fde18e](https://github.com/ticoteam/runner-rust/tree/6fde18e3248a281c0f1354bd563060f1ac20ae2c) | Replace the embedded synthetic Pi script before the release build. |
| Blood | [3f236cd](https://github.com/ticoteam/runner-blood/tree/3f236cd0658cab8f583eb495e5956f61cf9e78f1) | Install the same script as the temporary fake provider. |
| Rattle | [5b4aea1](https://github.com/ticoteam/runner-rattle/tree/5b4aea18445531a5493dec32e2b2fc0fa044c623) | Run the checked optimized executable with its Python supervisor, C child reapers and the same temporary Pi script. |

The workflow pins [the harness](https://github.com/ticoteam/runner-rust/tree/883ffe3863f298f4b1a0737a4bbffd3742402c85/common-pi). Each of six jobs runs one permutation of the three builds. For each load of 1, 10 and 30 concurrent turns, the builds run sequentially on that worker. Every trial starts a new hub and runner. Each Pi child waits at a barrier until all expected children appear in the process tree. The hub samples memory and schedules a common release 250 ms ahead. Each child then sends 2,000 distinguishable text fragments at 10 ms intervals.

## Read the results

Each successful trial writes a JSON record marked `MATCHED_PI` in the last job step. Require all six successful jobs, nine records per job, the pinned revisions and one common peer digest. Verify all six orders at each load. Compare the median and range of each job-level measurement. For paired differences, subtract the two measurements on the same worker before aggregating.

- The hub checks sequence numbers, exact reconstructed text, final text, outcomes and one start and completion per turn. A joined row gives each included fragment the timestamp when the hub parsed that row.
- Delivery starts just before the peer serializes and writes each frame. Schedule-based figures include any producer delay. First-fragment percentiles use one observation per turn. Overall percentiles include all fragments.
- Throughput uses time from release until the final completion. The offered load is paced. The test does not measure saturation, real provider latency, retries or control-message urgency.
- Proportional set size divides shared pages among processes. The barrier sample separates providers, the rest of the runner tree and the Python hub. Peak RSS measures a single process over the trial and can include the Git revision check.
- Process tree CPU includes child processes. The provider subtotal ends at the last delta and overlaps that total. The driver records the hub's CPU separately.

The [first complete pilot](https://github.com/ticoteam/runner-rattle/actions/runs/52360722084) used only one execution order. Keep it separate from the balanced study. The frozen Rust and Blood revisions predate subsequent changes to how they combine text. These figures describe specific implementations and fixtures.
