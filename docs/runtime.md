# Runner timing on GitHub-hosted Linux x64

The [rewrite trial](https://github.com/ticoteam/runner-rust/actions/runs/52290616873) measured `cbfee5d` on 2026-12-28. The Rust source is identical to `d594fd8`. It predates the retry option and subsequent parity fixes. The coordinator ran the [original benchmark](https://github.com/ticoteam/runner-rust/actions/runs/52284418601) separately at [c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327). See [raw rewrite measurements](results/runtime.json) and [original rounds and reported medians](results/original-pace.json).

**At 30 turns the rewrite's adaptive first text p95 was 8.6 ms slower.** Control p95 was 2.3 ms faster and it used 2.0 fewer uploads per turn. These are observations from different processes and workers. With five rounds and different persistence, scheduling and backpressure, small differences should be treated cautiously. A one-turn round has just one first-text sample.

## Elapsed workload

Each row summarizes five complete rounds. The median is taken separately for each column after computing nearest-rank percentiles within each round. Times are milliseconds. First and control start at emission. The final two columns start at durable append. The hub shares one lock, sleeps 3 ms plus 15 µs per event and spends 1.5 ms per input poll. Each turn emits 2,000 deltas at 10 ms cadence, staggered by 7 ms per turn. Tool pairs precede deltas 400, 800, 1200 and 1600. The opening status, all deltas and tokens are excluded from the ten control samples. The rewrite verified the sequence, kind and full payload of every row. The 30 elapsed runs checked **824,920 events**.

| Runner | Pacer | Turns | Uploads/turn | Upload p95 | Input p95 | First p50 | First p95 | Control p95 | Commit first p95 | Commit control p95 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Tico | fixed | 1 | 687.0 | 4.1 | 3.1 | 49.2 | 49.2 | 51.2 | 48.8 | 50.9 |
| Tico | fixed | 10 | 482.1 | 43.1 | 39.4 | 58.5 | 85.6 | 79.8 | 85.3 | 79.6 |
| Tico | fixed | 30 | 154.2 | 137.3 | 125.8 | 118.6 | 237.7 | 254.5 | 234.8 | 254.2 |
| Tico | adaptive | 1 | 383.0 | 5.1 | 3.1 | 4.6 | 4.6 | 6.6 | 4.2 | 6.3 |
| Tico | adaptive | 10 | 65.3 | 20.0 | 17.9 | 8.3 | 13.6 | 36.2 | 13.1 | 35.9 |
| Tico | adaptive | 30 | 45.5 | 73.7 | 69.6 | 24.7 | 39.2 | 124.4 | 37.3 | 123.8 |
| Rewrite | fixed | 1 | 360.0 | 4.6 | 3.2 | 51.8 | 51.8 | 55.0 | 51.6 | 54.8 |
| Rewrite | fixed | 10 | 360.5 | 10.5 | 18.0 | 51.4 | 57.5 | 58.1 | 57.2 | 57.7 |
| Rewrite | fixed | 30 | 149.5 | 115.5 | 121.3 | 106.3 | 179.4 | 239.2 | 179.2 | 239.0 |
| Rewrite | adaptive | 1 | 367.0 | 4.6 | 3.4 | 4.8 | 4.8 | 5.8 | 4.4 | 5.5 |
| Rewrite | adaptive | 10 | 52.2 | 18.1 | 17.6 | 11.0 | 18.4 | 36.9 | 18.0 | 36.7 |
| Rewrite | adaptive | 30 | 43.5 | 66.2 | 57.5 | 29.3 | 47.8 | 122.1 | 47.6 | 121.9 |

The rewrite uses one journal per turn, a bounded 256-event producer channel and one four-worker Tokio runtime shared with the HTTP hub. The original benchmark uses SQLite and a separate server runtime. The rewrite's fixed control changes its pacing window only. Its buffering and storage remain those of the new design. The original fixed benchmark retains its original delivery behavior. See [delivery design](delivery.md).

## Resource cost of each elapsed process

The workload runs in a fresh optimized example process with a loopback hub. It exercises the real delivery code with synthetic producers. Provider children, the full supervisor and SQLite import are outside this measurement. Throughput covers the stream interval. Process wall time includes setup, validation and shutdown. CPU, I/O and switch counts include the hub. Each column is a median. Brackets give the five-round range. RSS is the maximum of individual processes in Linux wait accounting. A Python launcher can affect the initial high-water mark. Block columns count kernel operations. Switches are voluntary / involuntary.

| Pacer | Turns | Events/s | Wall s | User s | System s | Cores | Peak KiB | In / out blocks | Switches |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| fixed | 1 | 100.1 [100.1, 100.1] | 20.10 | 0.163 | 0.220 | 0.020 | 14832 | 0 / 22232 | 17707 / 4 |
| fixed | 10 | 997.8 [995.0, 998.0] | 20.20 | 1.084 | 1.501 | 0.126 | 25384 | 0 / 222384 | 162348 / 459 |
| fixed | 30 | 2958.6 [2866.8, 2960.2] | 20.50 | 1.959 | 3.350 | 0.265 | 64100 | 0 / 565344 | 350921 / 7209 |
| adaptive | 1 | 100.1 [100.1, 100.1] | 20.10 | 0.160 | 0.237 | 0.021 | 14832 | 0 / 22344 | 17816 / 4 |
| adaptive | 10 | 997.9 [988.1, 998.0] | 20.20 | 0.537 | 1.044 | 0.078 | 25724 | 0 / 172912 | 121774 / 105 |
| adaptive | 30 | 2970.7 [2949.0, 2972.9] | 20.42 | 1.404 | 2.797 | 0.221 | 63772 | 0 / 512664 | 315405 / 5484 |

Workers used ubuntu-24.04 x86_64, image 20261129.29.1, 4 logical cores, 16,366,488–16,367,500 KiB RAM and rustc 1.100.1 (20ddd0171 2026-11-25). Release binaries came from locked Cargo builds with stripped debuginfo. The rewrite executable was 14,379,960 bytes on each worker. The original run reported 28,719,864 bytes. These executables have different feature coverage. The rewrite uses fake providers and excludes production enrollment.

## Idle and startup

The [idle harness](idle.md) recorded five clean stops at ten seconds each, zero starts, 8 [8, 8] empty claims and one heartbeat per run. Time to receive the first heartbeat was 12.33 [11.61, 31.12] ms. A separate version command took 1.134 [1.015, 1.350] ms including process launch and exit, using ten calls per worker and the median of their medians.

The idle process used 0.0026 [0.0025, 0.0046] user seconds and 0.0078 [0.0058, 0.0089] system seconds over 10.012 [10.010, 10.012] wall seconds. Average cores were 0.00104 [0.00103, 0.00115]. End-of-interval RSS was 10844 [10744, 10928] KiB. Process VmHWM was 10844 [10744, 10928] KiB and wait4 peak RSS was 20692 [20580, 20888] KiB. Median input/output blocks were 0 / 696, with 174 / 1 context switches. This short observation excludes periodic work beyond the first heartbeat.

## Compatibility costs

Times in milliseconds per complete batch, median [min, max]. Each synthetic SQLite source contains 2,012 unacknowledged events per attempt. [The adapter](shared.md) imports sequentially then reopens the same snapshot. The separate [active index](reader.md) observation includes claim, start and completion state-file synchronization, without an HTTP round trip. Each cell excludes test setup outside its timer. Adding these batch times to a per-event percentile would mix different quantities.

| Turns | Initial import | Repeat import | Claim and start | Complete |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 4.06 [3.52, 4.53] | 3.64 [3.31, 4.01] | 13.07 [7.72, 32.61] | 2.42 [2.34, 3.31] |
| 10 | 39.23 [33.60, 42.44] | 32.12 [30.22, 36.04] | 38.95 [35.31, 50.21] | 25.53 [22.98, 48.47] |
| 30 | 145.35 [128.93, 182.02] | 156.03 [127.36, 171.67] | 113.95 [97.01, 143.38] | 94.74 [78.81, 148.18] |

## Accelerated and simulated checks

One round each. Accelerated removes staggering and producer sleeps but retains real hub delays. Simulated uses a paused Tokio clock, actual filesystem operations and direct in-process transport. Its latency percentiles use the virtual clock. Its events/s uses elapsed wall time. Both modes checked row equality. These numbers are separate from the elapsed comparison.

| Mode | Pacer | Turns | Wall ms | Virtual ms | Events/s | Uploads | First p95 ms | Control p95 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| accelerated | fixed | 1 | 141 | — | 14267 | 21 | 8.0 | 130.0 |
| simulated | fixed | 1 | 654 | 20094 | 3076 | 381 | 48.0 | 56.0 |
| accelerated | fixed | 10 | 1187 | — | 16955 | 210 | 61.6 | 1150.0 |
| simulated | fixed | 10 | 5065 | 20157 | 3973 | 3775 | 51.0 | 53.0 |
| accelerated | fixed | 30 | 3535 | — | 17076 | 630 | 179.1 | 3433.9 |
| simulated | fixed | 30 | 5974 | 20378 | 10104 | 4844 | 176.0 | 192.0 |
| accelerated | adaptive | 1 | 142 | — | 14135 | 21 | 7.7 | 133.5 |
| simulated | adaptive | 1 | 640 | 20094 | 3145 | 386 | 4.0 | 4.0 |
| accelerated | adaptive | 10 | 1202 | — | 16736 | 219 | 63.0 | 1163.9 |
| simulated | adaptive | 10 | 4928 | 20160 | 4083 | 511 | 13.0 | 32.0 |
| accelerated | adaptive | 30 | 4194 | — | 14393 | 801 | 189.5 | 4071.8 |
| simulated | adaptive | 30 | 6120 | 20299 | 9863 | 1264 | 37.0 | 97.0 |

[Reproduction and instrumentation](measurement.md) · [Workload workflow](../.github/workflows/workload.yml)
