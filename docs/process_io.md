# Provider pipes

The [worker](../src/turn.rs) still launches only the synthetic executable or the isolated, temporary Pi fixture on Linux. The [pipe code](../src/turn/process.rs) receives the child after spawn. It adds a Tokio stderr task per process. The [interpreter measurements](barrier.md) predate this change. They include the interpreter and its direct process costs. New memory, CPU and latency effects of the additional task and frame scan are unknown.

## Reference and decisions

* [Framing](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lines.rs) bounds provider records. The rewrite counts bytes before LF below Tokio's line reader, including a CR if present. A read can contain several complete records followed by an oversized one. Earlier complete records remain available and the failed stream stays failed. The 64 MiB ceiling also applies at EOF. The pinned byte reader allows one extra byte without LF at EOF. The rewrite deliberately rejects it. Cancellation and [parking](kept_sessions.md) preserve the limit and partial line.
* [Codex exit handling](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1028-L1071) distinguishes reader termination and process termination. The previous active driver could wait indefinitely on a live child after losing stdout. It now gives the synthetic process 250 ms to exit after EOF or a read error, requests termination and waits up to one second for reaping. Waiting occurs outside the cancellable read so a concurrent input poll cannot abandon a wait that closed stdin. In the opposite order, the ordinary turn checks process status once per second and allows 100 ms of final stdout after observing exit. Slow event delivery can delay a check. The 250 ms and one-second timings are local choices.
* [Stderr capture](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/run_diagnostics.rs) operates separately from stdout. The rewrite keeps at most 200 static labels, always below 64 KiB, and discards the content of lines longer than 8192 bytes. A byte matcher recognizes a single exact fixture label. Every other line, including invalid UTF-8, receives a fixed omission or redaction label. No untrusted stderr text enters a persisted event, exit reason or log. A normal active turn samples changed diagnostics once per second. On process failure the worker waits up to 100 ms for final stderr and appends any changed snapshot before reporting the exit. A resumed worker forgets the previous tail and partial match.

## Evidence to collect

Run the trusted GitHub-hosted Verify workflow. The unit tests are selected by `cargo test --locked --lib turn::process::tests`. The binary exercise is selected by `cargo test --locked --test process_io`. Each outcome is pending hosted verification.

| Test | Required observation |
| --- | --- |
| `record_limit_counts_bytes_and_never_resynchronizes` | CRLF, multibyte UTF-8, exact limit, valid records before overflow, sticky overflow with and without a trailing newline, three buffer sizes |
| `cancelled_read_keeps_the_frame_and_its_budget` | A split record survives a cancelled poll. The earlier bytes still count against the limit. |
| `stderr_retains_only_whole_labels_and_forgets_old_lines` | Exact and excessive line lengths, invalid bytes following a known prefix, a split label, eviction and unchanged snapshots |
| `stderr_resets_at_reuse_and_bounds_drain_with_a_writer_open` | A reset clears history. An open synthetic writer cannot keep the drain alive after its timeout. |
| [`lost_stdout_and_stderr_flood_do_not_block_the_next_claim`](../tests/process_io.rs) | A 256 KiB line, an unknown line and an unterminated fixture label reach only the sanitized diagnostic. Exit code 9 survives. On Unix a second fixture drops stdout and sleeps for 30 seconds. The entire sequence including a healthy follow-up must finish within 15 seconds. |

## Remaining gaps

The label scheme suppresses arbitrary diagnostic detail. It does not implement the reference's selective redaction with credentials lent across attempts. Late pipe data can cross a reuse boundary. The reset covers bytes already consumed. A successful fast turn can finish before a sample. Setup, compaction, resident voice and parked reads share the frame limit and stderr drain, with their own termination paths and no periodic diagnostic events. Pi uses the common UTF-8 reader here. The [pinned Pi reader](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L1248-L1263) can discard individual malformed byte records. The current adapter reports a signal as exit code -1. Process groups, a real descendant inheriting stdout, forcible cleanup after a failed kill, production providers and the closed-stdout fixture outside Unix remain unproved.

One contributor worked on this slice on 2026-12-28 UTC. Reference inspection was underway by 13:29:44. The binary test and the split between cancellable reading and finalization were written by 13:33:39. The exact start, model usage, cache split, cost and first hosted result are unknown. No local build, test, formatting or lint ran for this slice.
