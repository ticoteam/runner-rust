# When the hub stores a tool event but its reply is lost

Two runs of [the diagnostic workflow](../.github/workflows/tool-retry.yml) compare the [original driver](https://github.com/ticoteam/runner-rust/actions/runs/52380174847) at 0b32a3e with [buffered control handling](https://github.com/ticoteam/runner-rust/actions/runs/52380544432) at 32280c1. Both passed all 12 samples. These are single runs on separate x64 hosts. Use them to identify the sequence of events. [The five-round trials](pi_latency.md) are separate. [All 24 summaries](results/tool-retry.json) include timing, resource use and the original test verdicts.

The first driver processed a tool start and immediately journaled it. The delivery loop already drained committed rows, but the corresponding end still needed a second journal commit. None of the 656 pairs in the first run shared an upload. Losing the first receipt froze that upload for an identical retry and the end waited in sequence behind it.

The new driver polls for complete Pi tool frames without waiting. It handles at most 64 tool rows together, with at most 256 KiB of additional input. It preserves a partial line inside the split reader and puts any other record back for the next active or parked read. It processes each control in order, then commits adjacent tool events together. Transport size limits can still split a group. Ordered sequence numbers, the retry key and the default one-second delay are unchanged.

## Managed observations

One synthetic Python process per turn emits 2,000 markers and four tool pairs. Every HTTP event upload incurs a serialized 3 ms plus 15 µs per row in the loopback hub. The controls case acknowledges every upload. The other three cases store the first upload containing a tool and close the connection without replying once per turn. Retry uses two immediately consecutive writes. Buffered places both frames in one write. Delayed waits 200 ms between frames. The hub rejects a different request body or idempotency key and stores each row only once. All 123 retries matched in each run.

Times are p95 in ms. Old and new tool include all eight tool rows per child. Start and end measure only the first pair on the new driver, from each frame's own emission. Together counts pairs received in one request. Retry measures the time from deciding to close until processing the replay, including the hub service time.

| Case | Children | Old tool | New tool | Start | End | First together | All together | Retry |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| controls | 1 | 8.55 | 5.05 | 4.48 | 4.44 | 1/1 | 4/4 | — |
| retry | 1 | 1012.99 | 8.21 | 4.59 | 4.56 | 1/1 | 4/4 | 1005.18 |
| buffered | 1 | 1012.92 | 4.64 | 4.56 | 4.55 | 1/1 | 4/4 | 1004.11 |
| delayed | 1 | 812.50 | 813.81 | 4.41 | 813.81 | 0/1 | 0/4 | 1005.10 |
| controls | 10 | 11.88 | 5.71 | 7.14 | 7.11 | 10/10 | 40/40 | — |
| retry | 10 | 1014.77 | 9.14 | 8.90 | 8.87 | 10/10 | 39/40 | 1009.64 |
| buffered | 10 | 1015.17 | 4.80 | 4.76 | 4.75 | 10/10 | 40/40 | 1005.33 |
| delayed | 10 | 815.70 | 815.31 | 4.52 | 818.51 | 0/10 | 0/40 | 1006.98 |
| controls | 30 | 16.85 | 10.19 | 13.24 | 13.21 | 26/30 | 113/120 | — |
| retry | 30 | 1017.01 | 11.22 | 7.95 | 1023.76 | 28/30 | 112/120 | 1023.21 |
| buffered | 30 | 1024.58 | 9.29 | 9.64 | 9.63 | 30/30 | 120/120 | 1018.00 |
| delayed | 30 | 820.52 | 823.87 | 8.58 | 833.27 | 0/30 | 0/120 | 1015.37 |

At 30 children with immediate separate writes, two of the first ends were unavailable at the poll. First-end p95 still exceeded one second even though aggregate tool p95 fell to 11.22 ms. For one buffered write all 120 pairs arrived together. For delayed writes every start reached the hub before its end was emitted. The end then waited for the original upload to be acknowledged. Delaying the start to hide that residual tail would change observable behavior.

The workflow builds with locked dependencies in release mode. Its numeric artifact has the job number, tool index, sequence number and emission, commit, post and receipt timestamps. The [checker](../scripts/pi_latency.py) matches those to the first send, validates exactly the expected replay sequences, and confirms marker and tool order. Timing attribution uses the local system clock in one machine. This test exercises loopback HTTP and the synthetic Pi protocol. It does not measure a live provider or network.
