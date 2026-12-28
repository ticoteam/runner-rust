# Runtime after the voice and usage changes

[Run 52301600225](https://github.com/ticoteam/runner-rust/actions/runs/52301600225) measured 4e0e982f319e61d5a29bcccfcf288f4db7e235c6 on 2026-12-28 UTC. The [frozen results](runtime.md) and original baseline remain separate. The [raw measurements](results/runtime-iteration.json) include five release builds, worker details, resource counters and exit codes, idle measurements, the two SQLite adapter measurements and two distinct runtime experiments. All five jobs passed. The release binary was 17,866,640 bytes. Median process startup for the version command was 1.066 ms. Each worker recorded its own median of ten launches.

## Paced uploads

The [frozen protocol](runtime.md) was repeated with the new executable and example. Values are independent medians of five elapsed rounds on standard GitHub-hosted Ubuntu 24.04 x64. Latencies are nearest-rank p95 in milliseconds per round. The first two latency columns start at emission and the next two start at durable commit. Each turn contributes one first-text and ten control observations. All 824,920 elapsed rows matched. The twelve extra accelerated and simulated runs are in the raw data only and excluded here.

| Pacer | Turns | Uploads/turn | First | Control | Commit first | Commit control | Events/s | Cores | Peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Adaptive | 1 | 368.0 | 4.75 | 6.06 | 4.49 | 5.68 | 100.1 | 0.0178 | 14,808 |
| Adaptive | 10 | 52.1 | 15.11 | 32.83 | 14.89 | 32.60 | 997.7 | 0.0750 | 25,452 |
| Adaptive | 30 | 43.5 | 44.56 | 108.72 | 44.33 | 108.61 | 2,972.9 | 0.1946 | 61,924 |
| Fixed | 1 | 361.0 | 51.28 | 53.38 | 51.13 | 53.23 | 100.1 | 0.0198 | 14,808 |
| Fixed | 10 | 363.2 | 55.06 | 61.20 | 54.82 | 61.08 | 997.9 | 0.1036 | 25,356 |
| Fixed | 30 | 149.5 | 183.03 | 231.93 | 182.72 | 231.63 | 2,957.6 | 0.2249 | 63,956 |

At 30 turns, the new adaptive first-text and control results were 3.2 and 13.4 ms below the freeze. The fixed control was slower than adaptive at all three loads. Worker noise and the changed binary prevent attributing a change to any individual patch. The pacing example drives the journal and loopback transport without spawning providers. SQLite projection and import are timed separately. Median claim plus start projection at 1, 10 and 30 turns took 7.39, 37.47 and 117.20 ms. Completion took 2.64, 25.73 and 92.86 ms. Median initial import took 3.57, 37.66 and 115.40 ms.

## Concurrent provider processes

The [barrier fixture at this revision](https://github.com/ticoteam/runner-rust/blob/4e0e982f319e61d5a29bcccfcf288f4db7e235c6/scripts/turns.py) ran the release supervisor from a fresh directory for each load. It assigned separate synthetic Rust children in Codex, Claude, Antigravity and Pi order, repeating as needed. One turn uses Codex. The hub held all start responses until all children were present, read their resident sets from Linux process status, then let them receive their prompts. It checked contiguous event sequences, final text and completion counts. These are short replies. Each sample includes supervisor startup, real child process creation, persistence, HTTP and shutdown.

| Children | All admitted ms | First complete ms | Last complete ms | Wall s | User s | System s | Cores | Peak KiB | Runner KiB | Children KiB | Sum KiB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 23.30 | 30.49 | 30.49 | 0.0367 | 0.0074 | 0.0137 | 0.6515 | 21,104 | 14,236 | 5,860 | 20,228 |
| 10 | 57.70 | 84.01 | 132.12 | 0.1397 | 0.0401 | 0.0721 | 0.8267 | 21,104 | 16,464 | 52,872 | 69,208 |
| 30 | 149.92 | 198.72 | 297.99 | 0.3086 | 0.1188 | 0.1956 | 1.0187 | 21,492 | 18,088 | 157,044 | 175,192 |

Peak is maximum individual RSS reported by wait4. CPU includes waited descendants. Runner, children and sum are pre-prompt samples. Shared pages can be counted repeatedly. Each column is summarized independently, so the sum of two medians can differ from the median of their sums. Python hub costs and proportional memory were unavailable in this trial. The idle control measured 10.013 s wall time, 0.0052 s user, 0.0104 s system, 0.0016 cores, 20,760 KiB single-process peak and 13,500 KiB sampled resident memory. First heartbeat arrived at 55.23 ms. Raw records include block I/O and context switches.
