# Delivery and hub notices

Scope is the pinned public runner at `c4cf6bd113`. This implementation uses a per-attempt transaction log and a Tokio publisher. No original runner code is linked. All tests use synthetic data. The tables name proposed evidence. See the coordinated run records for actual outcomes. No check was executed by the delivery agent.

## Behavior and evidence

| Pinned reference area | Independent behavior | Evidence in this repository |
| --- | --- | --- |
| `state.rs` append, batch, pending, ack | One-based contiguous sequences. One framed JSON line and sync per batch. The intended upload range is synced before it is sent. An acknowledgment is written without its own sync. The next batch, range, flush or finish covers it. A file lock excludes another writer. Reopen truncates only an incomplete last record and checks recorded sequences, ranges and cursor movement. | `tests/delivery.rs` recovery, corrupt record, partial ack |
| `runner.rs` flush and event compatibility | A persisted range fixes the `events:{attempt}:{first}:{last}` identity even when new rows arrive after a lost answer. A partial ack advances only the accepted prefix. One POST at a time per attempt. At most 100 rows and 1,800,000 serialized bytes, except a single oversized row. A 413 halves the row cap. Only the specific planned-drain refusal retries with that field removed. | body budget, invalid ack, legacy hub retry, recovery, partial ack |
| `upload_pace.rs` timing, active load, first text | A turn counts while uploading and for a second after its last successful batch. The window is 50 ms per active turn or four times smoothed upload duration, bounded to 50–1,000 ms. Later text and usage wait up to the oldest row's first second. A first visible row, control, 64 KiB or 100 events can release a batch. Retryable uploads wait [one second by default](retry.md). | `src/delivery/pace.rs` unit test, retry test with Tokio paused time |
| `execute/stream.rs`, `upload_pace/streamed.rs` | A queue of 32 groups applies backpressure before the durable append. Each group has 1–100 rows. Capturing a range leaves later rows for the next pass. A stopped owner can abort in flight. A lost lease records retirement and surfaces as `LeaseLost`. Normal finish flushes until acknowledged. | backpressure, recovery, unavailable then lost reply, lease loss, concurrent publishers, workload comparisons |
| `events.rs` | Incremental UTF-8 and CR/LF decoding, cursor, ready/resume and release change, reset, channel hints, bot and voice filters, reconnect schedule with injected jitter. Unknown runner kinds request a catch-up excluding keys. | `tests/delivery_notices.rs` |
| `upload_pace/streamed.rs` workload | See the benchmark below. Every sequence, kind and payload is checked at the synthetic hub before reporting a result. | `examples/pace.rs` and coordinated benchmark records |

The HTTP transport supplies a typed receipt. Retryable transport errors have no retry count limit. A caller can impose its own timeout, after which recovery replays persisted work. A terminal lost lease suppresses further replay and keeps the evidence on disk. Acknowledgments beyond the transmitted range, zero progress and a single-row 413 fail closed with pending rows retained. A partial reply causes a new request for the remainder.

## Benchmark

On a trusted GitHub-hosted comparison worker after compiling the release example, run each size in a fresh process to attribute peak resident memory. The commands below use the adaptive pacer. Repeat with `--fixed` for the 50 ms comparison. Set `--rounds` for repeated measurements in one process, which then share a peak resident memory high-water mark. Default sizes are 1, 10 and 30 simultaneous turns.

```sh
for mode in simulated accelerated elapsed; do
  for turns in 1 10 30; do
    target/release/examples/pace --mode "$mode" --turns "$turns" --deltas 2000
  done
done
```

Each turn has a waiting status, 2,000 text deltas, a tool start and completion before deltas 400, 800, 1200 and 1600, a final message, usage, and closing status. Starts stagger by 7 ms and events by 10 ms until the final three rows. A drive pass requests a flush and input poll once a second. A single hub writer sleeps 3 ms plus 15 µs per event for uploads and 1.5 ms for input polls. Scheduler and timer granularity affect all measurements.

- **Elapsed** uses real time, journal sync, HTTP over loopback, a four-worker runtime shared with the hub, and the independent implementation's JSON encoding. The upstream server used a separate runtime. Adapter and hub costs are included here.
- **Accelerated** removes producer delays and start staggering. The hub retains its delays. This measures throughput under queued load.
- **Simulated** uses a paused Tokio clock, a current-thread runtime and direct hub calls. Disk operations remain real. The JSON wall time measures the experiment and `simulated_ms` measures virtual time. Latencies in this mode use the virtual clock.

JSONL reports nearest-rank percentiles in milliseconds. First text and control latency start when emitted, with separate values starting after append. Empty samples are null. CPU includes both runner and hub from setup through turn completion. RSS is process peak through completion. Startup runs from entry to first service readiness, excluding process loading. Binary size describes the benchmark example. Measure the runner executable separately. Failed checks prevent a verified record.

## Limitations

- The old 50 ms rule is reachable only through the comparison constructor used by the example. The pinned implementation's obsolete drain-until-empty and shared database lock modes are omitted. The reference calls those only from the old benchmark and test controls. The example compares pacers over the same journal.
- There is no cross-attempt database lock. A slow sync of the final acknowledgment or the next upload range for the same attempt can still delay a control row. Losing power before an acknowledgment is synced repeats that range under its original key, so the hub must accept a repeated key. The reference's stalled-ack timing guarantee remains unproved. No randomized scheduling proof, repeated process-kill or power-loss test is claimed.
- The journal is for a private experiment directory. Only the marked synthetic fixture adapter below reads SQLite. The journal does not compact acknowledged rows, defend against a hostile process mutating the directory, or coordinate multiple machines. Restart scanning is sequential, so a persistent outage on one attempt can delay later recoveries.
- Notice decoding and channel selection do not by themselves prove the live reconnect loop, staggered catch-up, shared outage grace, repeat of just-consumed hints, or each external listener. External voice, screen and checkout helpers are separate concerns.
- Startup before main, billing, compiler timings and agent usage are not inferred from benchmark output.

## Work record

Delivery agent began at 2026-12-28 11:14:26 UTC. Initial implementation and documentation reached handoff at approximately 11:23 UTC. Later changes and coordinated checks are recorded separately. Compile and first successful run times, cache reads and writes, uncached input, output, cost and model time were unavailable to this agent. No nested agents, local builds, suites, lint, benchmarks, installs, deployments or live providers were used. The initial compute instruction changed during this work to standard GitHub-hosted workers. The agent performed source reads and edits only. A useful design correction was persisting the intended request range before the first attempt. A retry that merely rereads the oldest pending rows can otherwise change its idempotency key when more data arrives.

## Shared SQLite fixture recovery

The initial delivery checkpoint `27976e8` passed according to the coordinating agent's [run 52284421424](https://github.com/ticoteam/runner-rust/actions/runs/52284421424). The subsequent SQLite work extends the initial implementation. That checkpoint is not evidence for this extension.

The adapter targets the public `attempts` and `events` columns from `runner_support/state.py` and the unfinished-row behavior in `runner-rs/src/state.rs`. It requires a temporary experiment directory and an explicit fixture marker. It does not search for a real installation.

1. Under a new temporary experiment root, create `legacy-fixture/SYNTHETIC` containing `runner-rust synthetic SQLite v1`. Use only synthetic rows in `legacy-fixture/runner.sqlite`. The fixture builder in `tests/delivery_compat.rs` shows the minimum schema, WAL settings and payloads.
2. Call `delivery::compat::import_fixture` before recovery. It ignores absent markers, rejects malformed markers and linked files, and opens the fixture read-only. It reads unsynced, nonhistorical attempts in row order in a single transaction. It imports rows after the saved ack with original sequence, kind and payload. A gap or inconsistent saved result fails the import.
3. Run `Delivery::recover` before sending returned completions. Use each completion's `complete:{attempt}` key and saved body. Missing results become interrupted completions with the local last sequence. After the hub accepts a result, `compat::complete` records the completion in the native journal. It refuses completion while rows remain pending.

The journal stores a snapshot fingerprint, an imported cursor and the event suffix in a single record. A repeat import keeps native ack progress. The marker and unchanged source fixture must remain present until completions have been sent. The adapter does not mutate the source cursor, sessions, inputs, epochs, import cursors, pending closes, attachment state or other tables. It assumes a quiescent fixture and a single migration process. Burst checkout publication and live concurrent upgrade races remain unproved. The test `shared_sqlite_pending_suffix_then_completion_with_repeated_restart` checks saved and interrupted outcomes, skipped history, original range keys, completion order and repeated restarts. The second test rejects changed snapshots, marker errors and sequence gaps.

The adapter work was added at approximately 11:27–11:29 UTC on 2026-12-28. The same agent also handled optional integrations. The initial combined handoff was at 11:32 UTC, about 18 elapsed minutes since that agent began. New evidence belongs to a later coordinated run.
