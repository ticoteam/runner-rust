# Review of c10612f

[Source and tests](https://github.com/ticoteam/runner-rust/commit/c10612f597df11025cf7ea3414bdce96b41347b7) · [Synthetic performance](workload-c10612f.md) · [Failure investigation](development.md#separating-the-failures)

This revision contains explicit lock release and the synthetic effort check. It includes the [heartbeat restart policy](follow.md), [task push attribution](task_pushes.md), [lost upload handling](tool_retry.md), and [managed recovery](managed_restore.md). Treat it as an independent development comparison with a loopback hub and disposable provider processes. Keep [71b658e](review-series.md), 18842cb and later development commits outside its measurements.

**Recommended for the synthetic comparison.** All six verification attempts passed at the recorded revision. The later branch head has separate debug results. Full parity remains unverified.

## Verification

The tables count each compiled top-level test once per suite. Extra observer invocations, targeted loops and nested child processes do not increase the counts. The x64 workflows check traces against CodexReleaseHost and RunnerUpdateDrain using EveryState and include broken controls. See [what the schedules establish](proof_fidelity.md). The debug workflow also runs lint, formatting and report checks.

| Suite | First attempt | Second attempt |
| --- | --- | --- |
| Linux x64 debug | [1,508 passed](https://github.com/ticoteam/runner-rust/actions/runs/52396172558/attempts/1) · [phases](results/verify-c10612f-1.json) | [1,508 passed](https://github.com/ticoteam/runner-rust/actions/runs/52396172558/attempts/2) · [phases](results/verify-c10612f-2.json) |
| Linux x64 optimized | [1,508 passed](https://github.com/ticoteam/runner-rust/actions/runs/52396172612/attempts/1) · [phases](results/verify-c10612f-optimized-1.json) | [1,508 passed](https://github.com/ticoteam/runner-rust/actions/runs/52396172612/attempts/2) · [phases](results/verify-c10612f-optimized-2.json) |
| Linux ARM and macOS 15 | [1,508 and 1,484 passed](https://github.com/ticoteam/runner-rust/actions/runs/52396172986/attempts/1) | [1,508 and 1,484 passed](https://github.com/ticoteam/runner-rust/actions/runs/52396172986/attempts/2) |

The macOS suite lacks 24 checks present on Linux ARM. They cover placement and grant timing, synthetic display and compute offers, interpreter-backed Pi, inherited writers and worker termination. These cases remain unverified on macOS. The ARM package-cache loop exercises one selected case 100 additional times per successful workflow attempt.

## Assertion coverage

The [reference inventory](results/reference-c10612f.md) and [rewrite index](results/checks-c10612f.md) preserve the debug repeat’s Markdown artifact in two parts. Of 1,561 declarations in 142 reference files, 1,053 have partial links to 1,025 distinct rewrite checks. Another 505 lack reviewed links and three are omitted. The largest unverified groups are execute/tests.rs (36), hosts/claude.rs (32) and hosts/antigravity.rs (20). These counts describe evidence gaps. They do not measure the percentage of functionality implemented.

The index identifies 1,497 individual successes and marks 11 results unknown. I checked the [second debug log](https://github.com/ticoteam/runner-rust/actions/runs/52396172558/attempts/2) for those eleven lines. All nine tests in the [conflict module](https://github.com/ticoteam/runner-rust/blob/c10612f597df11025cf7ea3414bdce96b41347b7/tests/git_recovery.rs#L10) ran under the parent Cargo target. The other two are `codex_turn_cwd_is_not_a_thread_setting` and `permission_reply_cannot_add_fields`. Libtest printed “should panic” before the successful result. The [scanner](https://github.com/ticoteam/runner-rust/blob/c10612f597df11025cf7ea3414bdce96b41347b7/scripts/coverage.py#L3057) expects a matching target path and an undecorated test name. The original labels remain visible.

## Suitability and limitations

- The measured paths use real subprocesses, the journal and HTTP to a loopback hub. Pi workloads validate numbered text and tool events. The scheduler benchmark measures its own producer and transport. Its elapsed control latency and the CLI’s tool latency describe different paths.
- Real provider CLIs, service installation, account access, deployment and remote updates are excluded by design. The original Rust baseline and synchronized three-way comparison are separate studies.
- [State import](shared.md) uses marked fixtures. Arbitrary native upgrades, real multi-user isolation, complete descendant cleanup and Windows behavior remain unverified. The three deliberate omissions concern obsolete mail migration on upgrade.
- [Session parking](development.md#28-december-2026-2126-utc) can refuse a large inventory. A concurrent write during final directory removal remains a risk. No deployment or live recovery recommendation follows from these results.
- At this SHA a missing Codex terminal can leave the owning attempt without its tool end. Initial publication also lacks the later distinction between a local branch at the tracked tip and the tracking branch itself. These affect specific managed flows outside the paced Pi workload. [Publication checks](checkout_turn.md) and [command settlement](codex_park.md) belong to later commits.

## Build and edit study

All [five pairs](https://github.com/ticoteam/runner-rust/actions/runs/52396172662) passed at this exact source and test revision. The [full report](results/ci-checkpoint-c10612f-1.md) gives medians, ranges, flags, worker details, compiler initialization, fetch, check, archive, proof, edit and verification timings. The [numeric records](results/ci-checkpoint-c10612f-1.json) include 185 commands and five additional controls that correctly exited with code 7. All ten passes ran 1,508 tests each with none ignored and completed the proof step. Billing and cost are unknown.

Each GitHub-hosted Ubuntu 24.04 x64 worker used four logical cores with preinstalled rustc and cargo 1.100.1. The [harness](measurement.md#candidate-protocol) ran one cold pass with empty Cargo directories, then restored a local snapshot on the same worker. The snapshot preceded the edit. No network cache transfer was measured. Cargo reported 200 rebuilt artifacts for each initial cold profile and zero for each initial restored profile. Every optimized no-op also reported zero rebuilt artifacts. Both binaries had to return “Synthetic reply” before the edit and “Measured reply” after it.

The table gives median command times. CPU combines user and system time. Peak memory is the largest individual process RSS in KiB.

| Command | Cold wall s | CPU s | Peak KiB | Restored wall s | CPU s | Peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Debug build | 57.441 | 127.260 | 1,904,000 | 0.174 | 0.105 | 61,144 |
| Optimized build | 140.506 | 437.945 | 1,557,640 | 0.097 | 0.095 | 61,460 |
| Optimized no-op | 0.096 | 0.098 | 61,840 | 0.097 | 0.093 | 61,372 |
| Debug rebuild after edit | 22.582 | 39.684 | 1,917,760 | 23.613 | 41.436 | 1,917,572 |
| Optimized rebuild after edit | 76.229 | 225.455 | 1,557,744 | 79.119 | 234.010 | 1,552,536 |
| Test suite | 391.523 | 680.823 | 2,102,876 | 243.791 | 100.987 | 151,452 |

The median snapshot contained 5,685,485,133 bytes, took 75.102 s to create and 106.402 s to restore. The complete cold and restored passes took 790.719 s and 455.276 s respectively. The median queue time was 3 s. Push to pair completion took 1,266 s [1,247, 1,519]. The restored builds reused the entire target tree, yet the one-line change still required over a minute of optimized compilation in each pass.

The median optimized binary in this study was 28,608,232 bytes. The separate [workload build](workload-c10612f.md) measured 28,594,336 bytes. Keep their measurements separate. The [earlier release profile experiment](results/release-pair.md) used 88d0a14 and does not isolate any change at c10612f.
