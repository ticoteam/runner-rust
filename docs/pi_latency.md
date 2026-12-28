# Sustained Pi text with a managed runner

## Why the first fragment differs

The comparison coordinator reported a single [pilot at 6fde18e](https://github.com/ticoteam/runner-rust/actions/runs/52356794215) with 30 independent Python processes. The Rust cases passed in a failed cross-project run. The reported first p95 was 64 ms. All 60,000 fragments reached the hub in 10,017 delta rows across 720 uploads. Their median and p95 from emission to parsed receipt were 528 and 979 ms. Those numbers are from the coordinator's harness and remain separate from this project's measurements.

The [pinned drive loop](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L954-L965) starts gathering only after the first output. We previously gathered even the first fragment. The corrected [gatherer](../src/turn/fragments.rs) still joins later compatible fragments for up to 50 ms or 16 KiB. At 10 ms spacing the pilot's 5.99 fragments per row are consistent with that window.

The [pinned pacer](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/upload_pace.rs#L139-L148) and [rewrite](../src/delivery/pace.rs) allow a second between successful uploads at 20 or more active streams. The first text and urgent controls can go immediately. A full batch, 64 KiB or one second of row age can also end the wait. Approximately uniform arrivals would spend 500 ms at median and 950 ms at p95 waiting in a one-second window. These are estimates. Neither bound includes time in the provider, journal or HTTP call. The [standard paced benchmark](runtime.md) includes tool pairs and starts with individual durable events, so its rows and uploads differ.

## Hosted attribution check

The [workload workflow](../.github/workflows/workload.yml) runs the release executable with a loopback Python hub and 1, 10 or 30 independent Python Pi fixtures. After a start barrier, each child sends 2,000 numbered markers at 10 ms intervals without tool events. A fixed final message replaces the streamed draft. This separate trial uses real elapsed time, local HTTP and the normal journal. There is no synthetic writer delay. The start barrier differs from the staggered paced benchmark.

Each marker carries its index, lateness against a monotonic schedule and wall timestamp just before encoding. The runner samples monotonic age since journal commit just before invoking the HTTP publisher. Only the explicit Python measurement configuration writes numeric timestamps and sequences to a temporary stdout capture. The hub timestamps parsed requests before taking its lock. All processes use the same host wall clock. Wall-clock correction and clock-read skew can affect the two intervals that cross processes. Recording after the HTTP response adds work between batches.

[Validation](../scripts/pi_latency.py) requires every marker exactly once in order, a separate first row and a matching commit for each received delta. Raw numeric samples belong to the corresponding workflow artifact. The four summary columns per distribution are nearest-rank median, p95, p99 and maximum. Queue time includes pacing and recording the pending upload. Send time includes serialization, transport and HTTP parsing. The precommit phase also includes child scheduling, pipe reads and aggregation. Distributions are evaluated separately so their percentiles need not add. Process usage includes waited children, with maximum individual RSS. Python hub and analysis usage is separate.

## 2026-12-28 results

[Run 52359078869](https://github.com/ticoteam/runner-rust/actions/runs/52359078869) passed all five rounds at [cc21441](https://github.com/ticoteam/runner-rust/commit/cc21441361bc5e34b6c7d906416ea0ac077d6fb5). The [raw measurements](results/runtime-cc21441.json) contain all 15 managed text cases, 75 other provider samples, 42 paced cases, 57 phase resource records, and the idle and SQLite samples. The five Ubuntu 24.04 x64 jobs used fresh release builds. The executable measured 26,120,680 bytes and median version startup took 1.081 ms. The run retains numeric samples in the five pi-fragments artifacts.

Each cell is the median of five round values. Each managed case delivered all text in order with a separate first row. Across the 15 runs the hub parsed 410,000 numbered fragments. Counts below are per round. Latencies are in milliseconds from emission to parsed receipt unless a phase is named.

| Children | Fragments | Delta rows | Uploads | First p95 | All p50 | All p95 | All p99 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 2,000 | 335 | 339 | 1.79 | 27.98 | 52.04 | 52.57 |
| 10 | 20,000 | 3,348 | 444 | 21.24 | 275.46 | 502.43 | 533.12 |
| 30 | 60,000 | 10,031 | 709 | 52.29 | 526.15 | 977.39 | 1,023.75 |

| Children | Emission lateness p95 | Before commit p95 | Queue p50 | Queue p95 | Send to receipt p95 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 0.09 | 51.47 | 0.28 | 0.36 | 0.34 |
| 10 | 0.07 | 51.27 | 249.53 | 475.74 | 1.09 |
| 30 | 0.07 | 50.92 | 499.01 | 950.34 | 2.25 |

The queue explains the near-second tail. Its p95 tracks the 500 ms and 1,000 ms pacing windows as concurrency increases. Before commit, six fragments typically share a row and p95 remains near the 50 ms gather period. The 30-child all-fragment p95 ranged from 975.62 to 979.24 ms. First p95 varied from 35.35 to 74.68 ms, overlapping the pilot. These trials show the corrected first-row boundary. They cannot isolate its timing effect from different workers and harnesses.

| Children | Wall s | User s | System s | Cores | Max RSS KiB | Harness cores | Harness max RSS KiB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 20.039 | 0.208 | 0.139 | 0.0159 | 21,216 | 0.0063 | 23,008 |
| 10 | 20.155 | 0.791 | 0.643 | 0.0675 | 22,236 | 0.0103 | 38,748 |
| 30 | 20.436 | 2.987 | 1.554 | 0.2366 | 27,564 | 0.0233 | 71,520 |

The separate [elapsed benchmark](runtime.md) matched all 824,920 rows across both pacers. The table excludes the 12 accelerated or simulated cases. First and control show p95 in ms from emission. The second pair starts at durable commit. Resources cover the benchmark process.

| Pacer | Turns | Uploads/turn | First | Control | Commit first | Commit control | Events/s | Cores | Max RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Adaptive | 1 | 368.00 | 4.60 | 5.58 | 4.38 | 5.34 | 100.11 | 0.0145 | 14,916 |
| Adaptive | 10 | 52.10 | 15.67 | 37.20 | 15.48 | 36.28 | 997.82 | 0.0595 | 25,668 |
| Adaptive | 30 | 43.37 | 46.26 | 102.09 | 46.05 | 101.89 | 2,973.16 | 0.1566 | 62,500 |
| Fixed | 1 | 360.00 | 50.09 | 56.01 | 49.86 | 55.63 | 100.11 | 0.0156 | 14,824 |
| Fixed | 10 | 362.30 | 55.59 | 60.10 | 55.40 | 59.99 | 997.96 | 0.0961 | 25,520 |
| Fixed | 30 | 149.07 | 182.05 | 233.52 | 181.81 | 232.89 | 2,958.20 | 0.1961 | 64,260 |
