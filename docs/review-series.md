# First review series

**Excluded from candidate selection.** Debug and platform verification passed twice. [Optimized verification](https://github.com/ticoteam/runner-rust/actions/runs/52390652909) failed one package cleanup test, and [four of five build pairs](results/ci-checkpoint-71b658e-1.md) completed. The third warm test pass failed during managed restore. The [investigation](development.md#first-review-disposition) keeps both failures separate from the successful synthetic workload below.

This [workload run](https://github.com/ticoteam/runner-rust/actions/runs/52390652934) used [71b658e](https://github.com/ticoteam/runner-rust/commit/71b658e3f9392f6f5db1cf47abe3b22cb4c05676). The separate [numeric records](results/workload-71b658e-1.json) contain five rounds on GitHub-hosted Ubuntu 24.04 x64 with four logical cores, image 20261129.29.1, 16367500 [16078384, 16367500] KiB RAM and rustc 1.100.1. The locked release build included the pace and import examples. The runner measured 28588712 [28588712, 28588712] bytes. The compiler was preinstalled.

Values are medians [minimum, maximum] across five workers. For percentiles each worker contributes a single percentile. Startup via ten version commands per worker took 1.418 [0.882, 1.487] ms using each worker’s median. The first idle heartbeat took 104.72 [94.39, 108.47] ms and idle RSS was 17740 [17524, 18040] KiB.

## Managed processes

The Python Pi fixture writes 2,000 numbered fragments per turn. The controls variant adds four pairs of tool boundaries per turn. All 30 paced and control trials passed, including ordered delivery of 820,000 fragments. Latencies run from emission to receipt. CPU sums user and system time for the runner and waited children. Peak RSS uses the single largest process. Memory across all processes is higher. The raw measurements include child RSS sums at admission.

| Traffic | Turns | Uploads/turn | First p95 ms | Tool p95 ms | All text p95 ms | Queue p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| python-paced | 1 | 339.00 [339.00, 339.00] | 2.15 [1.29, 2.26] | — | 52.03 [51.89, 52.16] | 0.47 [0.43, 0.70] |
| python-paced | 10 | 44.10 [43.80, 44.70] | 26.28 [23.23, 36.07] | — | 503.01 [501.91, 503.81] | 475.84 [475.12, 476.93] |
| python-paced | 30 | 23.63 [23.53, 23.73] | 45.35 [32.93, 63.02] | — | 977.18 [975.50, 980.45] | 949.88 [948.82, 953.87] |
| python-controls | 1 | 339.00 [339.00, 339.00] | 4.94 [4.24, 5.67] | 5.13 [4.72, 5.85] | 55.04 [54.95, 55.31] | 0.61 [0.49, 0.80] |
| python-controls | 10 | 44.20 [44.10, 44.60] | 62.03 [59.57, 78.20] | 5.83 [4.28, 9.20] | 506.83 [505.20, 508.90] | 479.85 [475.86, 479.96] |
| python-controls | 30 | 24.40 [24.27, 24.47] | 164.69 [148.77, 170.50] | 9.30 [7.30, 10.00] | 980.90 [979.55, 982.36] | 949.90 [949.69, 950.31] |

| Traffic | Turns | Wall s | CPU s | Peak KiB | Fragments/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| python-paced | 1 | 20.06 [20.03, 20.06] | 0.410 [0.388, 0.513] | 21356 [21312, 21424] | 99.7 [99.7, 99.8] |
| python-paced | 10 | 20.20 [20.12, 20.21] | 2.265 [1.830, 2.802] | 23400 [23008, 23492] | 990.1 [989.5, 993.9] |
| python-paced | 30 | 20.55 [20.35, 20.63] | 6.316 [4.676, 8.087] | 28704 [28008, 28948] | 2919.2 [2909.1, 2948.8] |
| python-controls | 1 | 20.06 [20.04, 20.06] | 0.423 [0.400, 0.530] | 21348 [21100, 21456] | 99.7 [99.7, 99.8] |
| python-controls | 10 | 20.24 [20.17, 20.25] | 2.271 [1.871, 2.878] | 22620 [22320, 22808] | 988.4 [987.6, 991.7] |
| python-controls | 30 | 20.66 [20.51, 20.69] | 6.433 [4.664, 8.596] | 26868 [26108, 27272] | 2904.1 [2899.4, 2925.0] |

At 30 simultaneous turns, steady text delivery still reflects the [one-second pacing window](pi_latency.md). The controls workload gives ready tools priority. At that load, 559 of 600 tool pairs arrived together. These rounds kept every receipt. See the [separate lost-receipt comparison](tool_retry.md) for retry latency and exact retransmission.

## Scheduler workload

Elapsed mode keeps 2,012 events per turn, including controls. The fixed 50 ms pacer runs only as a benchmark. It does not govern managed processes. Round one separately exercised accelerated and simulated time at each load for both pacers. All 42 scheduler cases passed. The elapsed rows below exclude all twelve non-elapsed trials.

| Policy | Turns | Uploads/turn | First p95 ms | Control p95 ms | Events/s | CPU ms | Peak RSS bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| adaptive | 1 | 367.00 [367.00, 369.00] | 4.69 [4.40, 4.81] | 6.25 [5.79, 7.15] | 100.11 [100.10, 100.11] | 438.73 [389.17, 532.97] | 15228928 [15142912, 15278080] |
| adaptive | 10 | 51.90 [51.50, 52.70] | 15.12 [14.93, 17.37] | 35.64 [30.99, 42.40] | 997.89 [997.75, 998.03] | 2243.72 [1446.77, 2466.25] | 25964544 [25845760, 26341376] |
| adaptive | 30 | 43.53 [43.23, 43.67] | 43.28 [41.15, 45.27] | 107.19 [96.14, 113.38] | 2973.17 [2972.78, 2973.28] | 5792.06 [3283.63, 6615.60] | 63279104 [62750720, 63918080] |
| fixed | 1 | 361.00 [360.00, 362.00] | 51.17 [51.01, 52.56] | 55.43 [51.90, 60.53] | 100.11 [100.10, 100.11] | 437.00 [385.67, 510.67] | 15171584 [15142912, 15253504] |
| fixed | 10 | 362.10 [358.90, 365.30] | 56.61 [54.69, 57.95] | 58.91 [57.64, 61.89] | 997.88 [997.79, 998.06] | 3355.80 [2006.26, 3608.17] | 25825280 [25710592, 26177536] |
| fixed | 30 | 150.23 [146.43, 150.37] | 186.73 [183.68, 193.45] | 234.55 [212.20, 249.95] | 2958.27 [2956.35, 2960.12] | 6609.00 [3744.54, 7399.97] | 65441792 [65011712, 65798144] |

## State adapters

The [compatibility boundary](shared.md) uses disposable SQLite data. The pinned reader observes new lifecycle records. The import benchmark times repeated imports separately.

| Turns | Claim and start ms | Completion ms | Import ms | Reimport ms |
| --- | ---: | ---: | ---: | ---: |
| 1 | 7.36 [4.02, 7.75] | 2.73 [1.47, 3.39] | 4.23 [2.59, 4.84] | 4.10 [2.56, 4.25] |
| 10 | 42.07 [21.87, 43.84] | 27.20 [15.14, 30.76] | 42.54 [24.31, 44.77] | 32.98 [21.15, 35.66] |
| 30 | 116.50 [63.14, 122.94] | 88.22 [45.40, 91.08] | 159.68 [89.51, 172.71] | 165.59 [90.71, 170.37] |
