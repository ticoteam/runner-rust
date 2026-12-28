# Matched provider process trials

[Run 52303317291](https://github.com/ticoteam/runner-rust/actions/runs/52303317291) at cf4c330275f1af8179ded2702de087e418d88078 on 2026-12-28 UTC passed all 45 samples. Each of five standard GitHub-hosted Ubuntu 24.04 x64 workers ran all three loads with mixed children and with Pi children. Each provider was a separate Rust process running the same release executable. The mixed order cycles through Codex, Claude, Antigravity and Pi. The [earlier pre-prompt observation](runtime_iteration.md) is separate.

## Pi RPC memory after receiving the prompt

For the held sample, every child acknowledged the prompt on its pipe and emitted a delta. The Python hub waited for all deltas, sampled Linux smaps_rollup for the runner, its direct children and itself, and released each child through a steer. A pass required the matching input receipts, continuous event sequences, expected reply and all completions. The first sample occurred before any steer was issued. Per-role RSS includes shared pages, PSS divides shared pages among users. Memory values are KiB and provider columns sum over all children before taking medians across five rounds. The wait for an input poll adds roughly one second and is excluded from the timing comparison below.

| Pi children | All prompted ms | Read duration ms | Runner RSS / PSS | Providers RSS / PSS | Hub RSS / PSS |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 29.45 | 1.20 | 14,612 / 10,725 | 5,820 / 2,315 | 21,264 / 12,067 |
| 10 | 80.20 | 3.17 | 15,912 / 10,073 | 58,788 / 10,018 | 21,660 / 12,463 |
| 30 | 188.82 | 7.52 | 17,688 / 11,505 | 176,400 / 22,649 | 22,656 / 13,434 |

## Unheld timings on the same workers

The pre-prompt admission barrier and process startup are included. The first provider mix alternates by load and round. Values are independent medians. The Python process was fresh per sample. Its counters cover handling, sampling and teardown after import. Runner CPU includes waited descendants only. KiB peak is the largest single-process RSS returned by wait4 and can include process startup. The [raw records](results/barrier.json) include block I/O, switches, CPU splits, launch and completion timings, pre-prompt VmRSS, separately sampled Python harness costs, exit codes and build results.

| Mix | Load | Last completion ms | Wall s | User s | System s | Avg cores | Peak KiB | Hub cores | Hub peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Mixed | 1 | 36.38 | 0.0432 | 0.0087 | 0.0183 | 0.6431 | 21,116 | 0.1332 | 21,116 |
| Mixed | 10 | 145.28 | 0.1593 | 0.0437 | 0.1019 | 0.9140 | 21,080 | 0.1840 | 21,452 |
| Mixed | 30 | 339.18 | 0.3511 | 0.1438 | 0.2601 | 1.1600 | 21,096 | 0.2269 | 22,568 |
| Pi | 1 | 38.06 | 0.0441 | 0.0088 | 0.0193 | 0.6382 | 21,140 | 0.1342 | 21,140 |
| Pi | 10 | 153.06 | 0.1617 | 0.0424 | 0.0996 | 0.9299 | 21,036 | 0.1904 | 21,420 |
| Pi | 30 | 353.60 | 0.3647 | 0.1304 | 0.2522 | 1.0807 | 21,092 | 0.2284 | 22,500 |

## Independent interpreter trial

A subsequent revision adds an explicit Linux-only development switch called python_pi_fixture under integrations. The launcher creates a temporary copy of the [embedded Python program](../tests/fixtures/pi_rpc.py), selects the fixed system Python 3 interpreter in isolated mode, clears inherited environment variables, disables bytecode and passes the adapter's actual argument vector. Only a private standalone turn is eligible. The script checks the arguments, working directory and environment before answering. The workflow verifies each interpreter via its own child process list, checks that no children or scripts remain, and takes a second held sample after all deltas. The runner shuts down its parked children together by closing their input and awaiting each exit with a shared two-second grace period.

The synthetic launcher cannot select a live provider. It discards stderr. A process that loses stdout before exiting, stderr overflow, restoration of persisted Pi history by an external process, plugin discovery and complete argument compatibility remain unverified. Warm reuse is tested with the same child in two turns. The fixture has no durable provider history. The measurements do not include loading a real provider or calling any model.
