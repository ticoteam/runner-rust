# Shared SQLite outbox evidence

## Recovery contract

The pinned [shared schema](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support/state.py) defines the outbox alongside side job tables. The [reference Rust state module](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs) filters unfinished attempts, selects the event suffix beyond the acknowledgment and saves results with the last sequence. The experiment reads a quiescent synthetic snapshot into native journals. See [delivery](delivery.md) for the marker, import rules and rejection cases.

On a trusted GitHub-hosted `ubuntu-24.04` x64 comparison worker, set `REFERENCE` to the pinned Tico checkout root and run `cargo test --locked --test shared`. CI requires the reference. Outside CI, the test returns early if the reference is absent. That skip provides no evidence.

`pinned_shared_schema_recovers_past_stale_completion_only_once` extracts the literal SQL initialization script from `runner_support/state.py` without running Python. It applies the complete schema in a temporary directory, seeds synthetic rows and uses a loopback HTTP hub. The assertions cover the following sequence.

1. Omit synced and historical attempts. Skip an attempt retired before import without creating its journal. Skip acknowledged sequence 1. Send sequences 2 and 3 in order despite reversed insertion, with the original kinds, payloads and range key.
2. Send an interrupted completion for the unfinished attempt. Its HTTP 409 response carries `stale_lease`. Continue in insertion order and deliver the other attempt's saved completion, including its session field and key.
3. Recreate the engine twice with the same state. Require the cumulative HTTP trace to remain unchanged. Direct reimport must return no completions and the helper must reject recording success for the stale lease. Check that the main SQLite file remains byte-identical.

The direct checks cover a distinction found during source review. A lost completion can leave a separate `.lost` marker even when the journal lacks a retirement record. The import and completion helpers must honor this marker just as the engine does.

This test does not exercise concurrent upgrade writers, a process kill, power loss, burst checkout publication, real account state, live side jobs or migration of sessions and auxiliary tables. SQLite may create read-side WAL metadata. The byte comparison only covers the main database. The reference can reread and update results in a transaction while another turn finishes. The adapter assumes a fixed source for the entire recovery.

## Adapter cost

Run `cargo run --locked --release --example import` on the same class of worker. Each `IMPORT_JSON` record reports one new fixture with 1, 10 or 30 pending attempts. Each has the [pace workload](../examples/pace.rs) of 2,000 deltas plus 12 other events, zero acknowledged rows and no saved result. The benchmark builds only the two outbox tables and unfinished index. It uses the same process for all sizes.

- `import_ms` measures elapsed time for the first adapter call, including SQLite reads, decoding, hashing and durable journal writes.
- `reimport_ms` measures an immediate repeat against the same source and journals before any delivery. Both calls can benefit from cached files.
- `source_bytes` and `journal_bytes` are logical file lengths excluding sidecars. `verified` requires the expected completion count, identities and final sequences on both calls and exactly one import per journal with all original event rows.

Fixture construction, verification, event uploads and completion delivery fall outside the timers. These measurements describe sequential snapshot processing. They provide no concurrent turn latency, independent cold-cache samples, CPU or peak memory measurements. Use the separate pace benchmark for streaming.

## Work record

One delegated agent reviewed the pinned schema and wrote this evidence from approximately 11:45 to 11:48 UTC on 2026-12-28. No nested agents or local execution of builds, checks, tests or benchmarks. Hosted verification and timings belong to the coordinating run. At handoff the outcomes, model time, cache reads and writes, uncached input, output and cost were unknown.
