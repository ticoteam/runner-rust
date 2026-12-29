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

## Follow-up with buffered first output and tool traffic

[Run 52377207857](https://github.com/ticoteam/runner-rust/actions/runs/52377207857) at [91fe82e](https://github.com/ticoteam/runner-rust/commit/91fe82eb3de497362e5622a555650724919658ec) passed five rounds. The [measurements](results/runtime-91fe82e.json) include all 105 managed cases, 42 pacing runs, idle and SQLite samples, worker metadata and phase resources. The optimized executable was 28,287,000 bytes. Median version startup took 1.088 ms. This development sample is separate from the fixed comparison revisions.

Each Python Pi process emitted 2,000 numbered markers at 10 ms intervals. The first output can include compatible text already buffered in one pipe read, bounded by 16 KiB. It never waits to gather the next read. A lone first write is checked separately in Rust. Marker order, row sequence and timestamps are checked for every fragment. Across the two series 820,000 text markers and 1,640 tool rows reached the hub.

* **Paced** measures text through HTTP parsing.
* **Controls** adds four tool start and end pairs before markers 400, 800, 1,200 and 1,600. Receipt is recorded after serialized hub processing of 3 ms per upload plus 15 µs per event. Both service and workload changed. The two series cannot isolate either cost.

Each cell shows the median of five within-round p95 values in ms with the minimum and maximum in parentheses. First text measures the oldest marker even for a multi-marker first row. Queue time starts at durable commit and ends before sending. Send time includes any simulated hub processing.

| Case | Children | First text | All text | Tool | Queue | Send |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| paced | 1 | 2.55 (1.75–2.84) | 52.08 (51.12–52.6) | — | 0.44 (0.31–0.81) | 0.33 (0.3–0.4) |
| paced | 10 | 36.31 (25.17–56.21) | 502.63 (502.32–503.81) | — | 476.03 (475.38–476.17) | 1.22 (0.73–1.54) |
| paced | 30 | 65.54 (56.79–78.58) | 977.42 (976.11–978.2) | — | 949.99 (949.21–950.71) | 1.94 (1.66–3.13) |
| controls | 1 | 5.24 (4.67–5.88) | 55.05 (54.17–55.77) | 8.39 (8.18–9.43) | 0.56 (0.34–7.74) | 3.44 (3.39–3.5) |
| controls | 10 | 55.81 (46.44–72.98) | 507.02 (504.8–508.23) | 13.01 (12.15–14.08) | 477.46 (475.75–478.05) | 5.38 (4.35–6.05) |
| controls | 30 | 156.61 (146.87–168.7) | 976.08 (975.81–976.67) | 27.06 (14.39–28.35) | 949.17 (948.84–949.28) | 11.58 (7.64–13.19) |

At 30 children the near-second text tail persists, with about 950 ms of queue time at p95. Tool boundaries reach the receiver much sooner. The first text result is sensitive to the service model. In the controls series the 30-child median first p95 was 156.61 ms, with 17.68 ms before commit. These are separate percentiles over different parts of delivery.

The next table reports medians except for the widest first row, which is the maximum across rounds. RSS is the largest individual process measurement in KiB. The separate hub measurements include analysis. The JSON also records child RSS sums at admission.

| Case | Children | Uploads per turn | Text rows | Wall s | Cores | RSS | Hub cores | Hub RSS | Widest first row |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| paced | 1 | 339.00 | 335 | 20.054 | 0.0199 | 21228 | 0.0062 | 22944 | 1 |
| paced | 10 | 44.40 | 3347 | 20.187 | 0.1067 | 23292 | 0.0134 | 38676 | 6 |
| paced | 30 | 23.63 | 10021 | 20.532 | 0.2728 | 28508 | 0.0290 | 71856 | 9 |
| controls | 1 | 343.00 | 336 | 20.057 | 0.0203 | 21200 | 0.0070 | 22992 | 1 |
| controls | 10 | 47.90 | 3360 | 20.224 | 0.1054 | 22476 | 0.0134 | 38636 | 3 |
| controls | 30 | 28.13 | 10079 | 20.642 | 0.2791 | 26516 | 0.0295 | 72080 | 8 |

### Separate elapsed scheduler comparison

The scheduler workload retains all 2,012 rows per turn, including the original control and polling schedule. The managed runs above coalesce text and have different polling. These are five-round medians for the scheduler only. The fixed 50 ms policy remains a benchmark control.

| Pacer | Turns | First p95 ms | Control p95 ms | Uploads per turn | Events/s | CPU ms | Peak RSS bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| adaptive | 1 | 4.89 | 6.57 | 368 | 100.11 | 418.98 | 15175680 |
| adaptive | 10 | 14.93 | 31.99 | 51.9 | 997.79 | 1906.89 | 26087424 |
| adaptive | 30 | 43.87 | 103.39 | 43.63 | 2972.69 | 4650.45 | 63606784 |
| fixed | 1 | 51.78 | 52.3 | 361 | 100.11 | 418.55 | 15175680 |
| fixed | 10 | 56.28 | 54.95 | 360.3 | 997.92 | 2786.87 | 26034176 |
| fixed | 30 | 183.29 | 240.38 | 149.63 | 2959.94 | 5246.62 | 65687552 |

Use the [workload workflow](../.github/workflows/workload.yml) on the trusted development branch. Its managed cases call [turns.py](../scripts/turns.py) with the Python fixture. The archived numeric samples retain the precommit, queue and send intervals. The [checker tests](../scripts/test_pi_latency.py) exercise the marker accounting separately.
