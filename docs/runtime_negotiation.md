# Runtime after capability negotiation

[Run 52318656063](https://github.com/ticoteam/runner-rust/actions/runs/52318656063) measured 082b01ca27a6a743c9e95d2fa0197d975819210e on 2026-12-28 UTC. All five GitHub-hosted Ubuntu 24.04 x64 jobs passed. The [raw data](results/runtime-negotiation.json) includes 57 command resource records, 42 paced rounds, 75 provider runs, 5 idle samples, 15 SQLite projections and 15 imports. The release binary was 21,371,472 bytes with rustc 1.100.1. Median version startup was 1.003 ms. The [earlier cohort](runtime_iteration.md) measured 17,866,640 bytes and 1.066 ms.

## Elapsed uploads

The [streaming protocol](runtime.md) ran five rounds per cell. Values are independent medians. Latencies in milliseconds use nearest-rank p95 per round. Each turn supplies one first delta and ten controls. The first latency pair starts at emission and the second at durable journal commit. All 824,920 elapsed rows matched. Twelve extra accelerated and simulated runs are excluded. This measures journal and loopback HTTP with a synthetic hub. Provider startup and SQLite projection have separate samples.

| Pacer | Turns | Uploads/turn | First | Control | Commit first | Commit control | Events/s | Cores | Peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Adaptive | 1 | 368.0 | 4.69 | 7.82 | 4.44 | 4.85 | 100.1 | 0.0213 | 14,844 |
| Adaptive | 10 | 52.1 | 16.85 | 35.31 | 16.62 | 34.56 | 997.9 | 0.0818 | 25,520 |
| Adaptive | 30 | 43.6 | 45.18 | 104.84 | 44.99 | 104.64 | 2,972.9 | 0.2355 | 62,244 |
| Fixed | 1 | 361.0 | 50.84 | 53.43 | 50.62 | 53.17 | 100.1 | 0.0210 | 14,824 |
| Fixed | 10 | 363.1 | 56.60 | 58.01 | 56.37 | 57.89 | 998.0 | 0.1267 | 25,276 |
| Fixed | 30 | 150.1 | 185.16 | 230.06 | 184.96 | 229.73 | 2,958.8 | 0.2728 | 63,852 |

At 30 turns adaptive first text ranged from 39.92 to 53.98 ms and control from 97.11 to 118.38 ms. The 4e0e982 medians of 44.56 and 108.72 ms fall inside those ranges. Mean CPU consumption rose from 0.1946 cores. Worker variation prevents attributing the change to an individual patch. Peak RSS is a single-process maximum. Raw records include wall, user and system seconds, I/O, context switches and exit codes.

## Idle and storage

Ten-second idle trials recorded median first heartbeat 96.66 ms, 7 claims, 0.0047 user and 0.0123 system seconds, 0.0016 cores, sampled RSS 14,688 KiB and process peak 20,688 KiB. The hub now answers the config handshake. Median adapter timings in milliseconds follow.

| Turns | Claim + start | Completion | Import | Repeat import |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 6.86 | 2.34 | 3.38 | 3.44 |
| 10 | 33.25 | 22.24 | 32.45 | 33.62 |
| 30 | 92.87 | 74.07 | 125.69 | 132.87 |

## Concurrent providers

Each worker ran the [paired protocol](barrier.md). Native Pi shares executable pages with the runner. Python Pi runs a temporary Python 3 fixture through the managed launcher. Before start acknowledgement mixed samples now see 1, 7 or 22 children. The other 0, 3 or 8 cold Claude workers wait for admission. Each Pi-only sample requires all children. Every run reported zero remaining children and scripts.

Held trials sample Linux smaps_rollup after all prompt acknowledgements and first deltas, before steer. Provider columns sum the children. RSS includes shared pages in each process and PSS divides them among users. Durations are milliseconds and memory is KiB.

| Pi | Turns | All prompted | Scan | Runner RSS / PSS | Providers RSS / PSS | Hub RSS / PSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Native | 1 | 26.75 | 1.11 | 16,364 / 12,396 | 5,812 / 2,309 | 21,332 / 12,116 |
| Native | 10 | 69.69 | 2.55 | 18,068 / 12,187 | 59,164 / 10,264 | 21,780 / 12,554 |
| Native | 30 | 161.61 | 6.02 | 20,268 / 14,166 | 176,416 / 23,491 | 22,720 / 13,473 |
| Python | 1 | 43.22 | 1.13 | 16,316 / 13,925 | 11,068 / 5,419 | 21,360 / 12,002 |
| Python | 10 | 120.17 | 3.63 | 18,196 / 15,733 | 110,628 / 49,590 | 21,788 / 11,997 |
| Python | 30 | 318.17 | 8.37 | 20,348 / 17,864 | 331,988 / 143,312 | 22,760 / 12,806 |

At 30 unheld turns the median last completion arrived after 281.00 ms mixed, 305.69 ms native Pi and 414.68 ms Python Pi. Runner CPU including waited children was 1.356, 1.248 and 2.714 cores. Corresponding hub costs were 0.235, 0.225 and 0.163 cores. Raw observations keep the two resource series separate at each load.
