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

## Recheck after lease and process changes

[Run 52309081315](https://github.com/ticoteam/runner-rust/actions/runs/52309081315) at de4b953 passed five rounds of all 15 cases on 2026-12-28 UTC. The [records](results/lease-barrier.json) contain 75 verified samples and five measured release builds. All cases reported zero remaining children and zero temporary scripts. Worker images, fixture code, per-turn setup, stream handling and renewal execution can all affect results. These are whole-revision measurements.

The held observation uses a separate Python hub, a Rust runner and either native Rust or independent Python Pi RPC children. It follows the first delta from every child and precedes their release. Memory is KiB, summed across children before taking medians. Read duration includes the three roles.

| Runtime | Children | All prompted ms | Read ms | Runner RSS / PSS | Providers RSS / PSS | Hub RSS / PSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust | 1 | 28.26 | 1.20 | 15,348 / 11,246 | 5,996 / 2,476 | 21,332 / 12,118 |
| Python | 1 | 37.76 | 1.36 | 15,276 / 12,991 | 11,072 / 5,425 | 21,376 / 11,977 |
| Rust | 10 | 78.07 | 3.06 | 16,880 / 11,194 | 58,676 / 10,043 | 21,772 / 12,517 |
| Python | 10 | 126.27 | 3.94 | 16,744 / 14,341 | 110,628 / 49,595 | 21,740 / 11,989 |
| Rust | 30 | 188.99 | 6.69 | 18,952 / 12,782 | 176,788 / 22,775 | 22,660 / 13,437 |
| Python | 30 | 326.36 | 9.26 | 18,812 / 16,451 | 331,968 / 143,311 | 22,736 / 12,762 |

Unheld samples include the pre-prompt barrier, startup and shutdown. CPU seconds include waited children. Peak RSS is the maximum for an individual process reported by wait4. Hub costs are separate.

| Runtime | Load | Last completion ms | Wall s | User s | System s | Avg cores | Peak KiB | Hub cores | Hub peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Mixed | 1 | 33.89 | 0.0394 | 0.0087 | 0.0183 | 0.6601 | 21,088 | 0.1432 | 21,092 |
| Rust Pi | 1 | 34.08 | 0.0413 | 0.0066 | 0.0177 | 0.5997 | 21,084 | 0.1378 | 21,084 |
| Python Pi | 1 | 48.19 | 0.0595 | 0.0253 | 0.0217 | 0.8223 | 21,076 | 0.1157 | 21,076 |
| Mixed | 10 | 134.16 | 0.1528 | 0.0446 | 0.0902 | 1.0302 | 21,096 | 0.1891 | 21,484 |
| Rust Pi | 10 | 130.95 | 0.1408 | 0.0399 | 0.0974 | 1.0156 | 21,096 | 0.1767 | 21,552 |
| Python Pi | 10 | 189.20 | 0.2169 | 0.2375 | 0.1566 | 1.9747 | 21,112 | 0.1383 | 21,576 |
| Mixed | 30 | 347.08 | 0.3598 | 0.1309 | 0.2685 | 1.2283 | 21,084 | 0.2182 | 22,492 |
| Rust Pi | 30 | 330.14 | 0.3426 | 0.1214 | 0.2928 | 1.2632 | 21,092 | 0.2147 | 22,628 |
| Python Pi | 30 | 463.22 | 0.5205 | 0.7510 | 0.4394 | 2.5238 | 21,084 | 0.1592 | 22,512 |

With 30 Python children, median unheld wall time rose from 0.4909 to 0.5205 s relative to d209234. Median runner PSS in the held sample rose by 833 KiB. The tests used the same workloads. These were different hosted workers and multiple functional changes intervened.
