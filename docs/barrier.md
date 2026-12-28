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

The synthetic launcher cannot select a live provider. The measured revision discards stderr. The [later pipe checks](process_io.md) address loss of stdout and stderr overflow. The measured revision exercises warm reuse with one child across two turns. A follow-up adds a separate history scenario. Four supervisor launches count synthetic turns under a UUID in the fixture home, with manual compaction before the second prompt and a changed fence before the third. The expected counts are 1, 2, 1 and 2. The fake stores only a counter. It cannot establish compatibility with native Pi session files, plugin discovery, installed versions or every command option. The measurements do not include loading a real provider or calling any model.

### Python and native outcomes

[Run 52304313604](https://github.com/ticoteam/runner-rust/actions/runs/52304313604) at d20923481e3e079cdc1f564ef70e54d323508576 passed all 75 measurements. [Raw data](results/python-barrier.json) include each phase, the mixed control, interpreter counts, release acknowledgements and the external harness counters. All measurements ended with zero remaining fixture processes and zero temporary scripts. This revision reaps parked children before supervisor exit. All five workers ran the same set of samples. Python followed the two unheld Rust cases at each load, so run order can influence differences.

| Pi RPC | Children | All prompted ms | Runner RSS / PSS KiB | Providers RSS / PSS KiB | Hub RSS / PSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust | 1 | 27.52 | 14,568 / 10,493 | 6,008 / 2,468 | 21,320 / 12,117 |
| Python | 1 | 38.23 | 14,544 / 12,198 | 10,916 / 5,269 | 21,348 / 12,003 |
| Rust | 10 | 70.35 | 15,908 / 10,020 | 59,328 / 10,073 | 21,732 / 12,533 |
| Python | 10 | 102.06 | 15,948 / 13,589 | 109,164 / 48,064 | 21,832 / 12,015 |
| Rust | 30 | 181.69 | 17,940 / 11,554 | 177,904 / 22,707 | 22,672 / 13,447 |
| Python | 30 | 227.52 | 17,988 / 15,618 | 327,540 / 138,756 | 22,684 / 12,750 |

At 30 children the supervisor's post-prompt RSS differed by just 48 KiB but its PSS differed by 4,064 KiB. The provider executable and shared pages materially change this comparison. The largest difference was in the children's own aggregate PSS. The separate unheld times below include the pre-prompt barrier. Each wall time ends at process exit and includes child cleanup.

| Pi RPC | Children | Last completion ms | Wall s | User s | System s | Avg cores | Peak KiB | Hub cores | Hub peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 1 | 32.55 | 0.0389 | 0.0096 | 0.0115 | 0.5097 | 21,112 | 0.1247 | 21,112 |
| Python | 1 | 44.99 | 0.0539 | 0.0192 | 0.0185 | 0.7162 | 21,172 | 0.0981 | 21,244 |
| Rust | 10 | 174.78 | 0.1829 | 0.0422 | 0.0648 | 0.6370 | 21,072 | 0.1568 | 21,452 |
| Python | 10 | 165.56 | 0.1959 | 0.2224 | 0.0989 | 1.8343 | 21,120 | 0.1316 | 21,504 |
| Rust | 30 | 306.91 | 0.3505 | 0.1163 | 0.1687 | 0.8337 | 21,104 | 0.1955 | 22,512 |
| Python | 30 | 437.15 | 0.4909 | 0.7389 | 0.2920 | 2.2351 | 21,196 | 0.1483 | 22,676 |

The [Linux fixture check](../tests/runner.rs) ran two successful prompts through one warm interpreter in [verification](https://github.com/ticoteam/runner-rust/actions/runs/52304313664). The benchmark uses independent fresh processes. The interpreter opens no network connection and never runs a tool or evaluates prompt data.
