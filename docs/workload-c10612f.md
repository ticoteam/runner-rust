# Managed workload at c10612f

[Five rounds](https://github.com/ticoteam/runner-rust/actions/runs/52396172879) used the locked release build of [c10612f](https://github.com/ticoteam/runner-rust/commit/c10612f597df11025cf7ea3414bdce96b41347b7) on GitHub-hosted Ubuntu 24.04 x64, image 20261129.29.1, four logical cores, 16366488 [16078388, 16367504] KiB RAM and preinstalled rustc 1.100.1. Each value gives the median [minimum, maximum] across five workers. For p95, each worker contributes its own 95th percentile. The [numeric records](results/workload-c10612f-1.json) include the other process mixes and the measurement harness.

The executable weighed 28,594,336 bytes on all five workers. Running the version command took 0.945 [0.880, 1.415] ms using each worker’s median. The first heartbeat took 102.62 [95.39, 118.60] ms. The idle runner used 17496 [17256, 18012] KiB RSS.

## Managed processes

All 30 Pi trials delivered 2,000 numbered fragments per turn in order, 820,000 in total. The control workload adds four pairs of tool boundaries per turn. The fake hub records latency from emission through receipt. At 30 turns it received 577 of 600 tool pairs together. These trials retained all receipts. The [retry experiment](tool_retry.md) measured lost receipts separately.

| Traffic | Turns | Uploads/turn | First p95 ms | Tool p95 ms | All text p95 ms | Queue p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| python-paced | 1 | 339.00 [338.00, 339.00] | 1.95 [1.47, 4.42] | — | 52.02 [51.76, 52.44] | 0.63 [0.31, 0.87] |
| python-paced | 10 | 44.20 [44.00, 44.40] | 21.40 [10.83, 64.97] | — | 503.00 [502.52, 503.40] | 476.28 [476.03, 476.52] |
| python-paced | 30 | 23.63 [23.47, 23.93] | 56.10 [39.63, 62.67] | — | 976.76 [975.87, 978.16] | 949.86 [948.91, 950.51] |
| python-controls | 1 | 339.00 [339.00, 339.00] | 4.76 [4.25, 5.26] | 4.71 [4.33, 5.03] | 55.06 [54.85, 55.47] | 0.78 [0.70, 3.30] |
| python-controls | 10 | 44.10 [43.90, 44.50] | 60.47 [48.16, 65.76] | 4.46 [4.20, 7.58] | 507.54 [504.63, 508.27] | 478.99 [477.20, 479.43] |
| python-controls | 30 | 24.20 [24.07, 24.63] | 154.20 [147.71, 157.61] | 7.80 [7.30, 13.53] | 981.28 [979.89, 982.95] | 950.20 [949.93, 950.36] |

The [pacing window](pi_latency.md) still dominates text latency under load. Ready tool events can go out sooner. CPU includes the runner and waited children. Peak RSS measures the largest individual process. Concurrent processes can use more memory in aggregate.

| Traffic | Turns | Wall s | CPU s | Peak KiB | Fragments/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| python-paced | 1 | 20.04 [20.03, 20.06] | 0.402 [0.260, 0.489] | 21372 [21284, 21408] | 99.8 [99.7, 99.8] |
| python-paced | 10 | 20.15 [20.11, 20.20] | 1.910 [1.344, 2.388] | 23156 [22968, 24180] | 992.8 [990.2, 994.4] |
| python-paced | 30 | 20.40 [20.35, 20.63] | 4.948 [3.492, 7.728] | 28532 [28228, 29468] | 2940.8 [2908.2, 2947.9] |
| python-controls | 1 | 20.04 [20.04, 20.07] | 0.405 [0.250, 0.542] | 21380 [21348, 21428] | 99.8 [99.7, 99.8] |
| python-controls | 10 | 20.19 [20.17, 20.23] | 1.904 [1.318, 2.374] | 22872 [22144, 23060] | 990.5 [988.4, 991.4] |
| python-controls | 30 | 20.55 [20.51, 20.73] | 4.848 [4.290, 9.570] | 26704 [26344, 27084] | 2919.8 [2894.6, 2924.8] |

## Scheduler

All 42 cases passed. The table includes the 30 elapsed trials with 2,012 events per turn. The other twelve trials used simulated and accelerated time, once per load and policy. The fixed 50 ms policy is a benchmark control only.

| Policy | Turns | Uploads/turn | First p95 ms | Control p95 ms | Events/s | CPU ms | Peak RSS bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| adaptive | 1 | 367.00 [367.00, 368.00] | 4.89 [4.47, 5.95] | 5.73 [5.28, 6.05] | 100.11 [100.10, 100.11] | 424.62 [336.41, 483.66] | 15306752 [15282176, 15339520] |
| adaptive | 10 | 52.00 [51.40, 52.40] | 15.94 [15.10, 23.48] | 33.01 [29.64, 47.99] | 997.75 [997.15, 998.04] | 1557.49 [1358.21, 2166.46] | 26165248 [25964544, 26578944] |
| adaptive | 30 | 43.57 [43.33, 43.77] | 41.48 [39.63, 45.12] | 103.01 [95.21, 136.23] | 2973.17 [2972.36, 2973.33] | 3771.88 [3525.59, 5758.76] | 63766528 [63582208, 64020480] |
| fixed | 1 | 360.00 [358.00, 364.00] | 50.69 [50.18, 50.95] | 53.41 [39.03, 55.25] | 100.11 [100.11, 100.11] | 406.04 [327.58, 483.50] | 15290368 [15179776, 15339520] |
| fixed | 10 | 362.00 [358.10, 363.80] | 57.67 [55.52, 59.48] | 57.93 [56.54, 59.54] | 997.87 [997.37, 998.03] | 2267.09 [2101.64, 3316.62] | 26087424 [25935872, 26234880] |
| fixed | 30 | 149.00 [146.37, 150.33] | 182.75 [175.29, 189.19] | 250.88 [212.17, 262.05] | 2957.75 [2955.27, 2961.45] | 4413.94 [3986.58, 6699.18] | 65634304 [65458176, 66138112] |

## SQLite compatibility

These [adapter measurements](shared.md) use disposable records. Projection exposes lifecycle writes to the pinned reader. Import reads existing records into the rewrite, including a second pass over the same data.

| Turns | Claim and start ms | Completion ms | Import ms | Reimport ms |
| --- | ---: | ---: | ---: | ---: |
| 1 | 7.48 [4.19, 10.34] | 3.09 [1.52, 4.15] | 3.35 [2.63, 11.64] | 2.75 [2.65, 4.31] |
| 10 | 36.20 [21.73, 60.23] | 30.23 [15.22, 45.49] | 33.08 [25.49, 53.74] | 23.40 [21.29, 32.10] |
| 30 | 104.96 [63.35, 182.48] | 72.61 [46.59, 135.16] | 118.64 [96.32, 158.09] | 112.46 [99.40, 159.98] |
