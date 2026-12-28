# Retrying imported results during a continuous run

## Reference and decision

The pinned [run client](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/main.rs#L560) allows one retry. The [HTTP client](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/client.rs#L329-L377) retains the idempotency key. [Recovery](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L600-L690) flushes outstanding events before completion, skips active attempts and continues past a transient refusal. It runs at [startup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1724) and during [maintenance](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1183).

Originally the synthetic snapshot path returned on its first retryable completion failure. That prevented startup from reaching unrelated native results. The supervisor now retains each deferred result's origin. An imported result carries its original body and key. Native recovery uses its own pending file and can remove a local crash marker. The two paths share a retry budget. An imported acceptance is recorded in its journal, a permanent rejection in a local refusal marker and a lost lease in a retirement marker. The marked source stays read-only. A fresh process can reconstruct unsettled results from that same fixed source. See [shared SQLite evidence](shared.md) for the pinned schema test.

## Regression cases

Run `cargo test --locked --test legacy_deferred` on a trusted standard GitHub-hosted Ubuntu 24.04 x64 worker. All three tests in [legacy_deferred.rs](../tests/legacy_deferred.rs) use temporary synthetic state. The HTTP cases bind to loopback. No provider is needed.

- `imported_and_native_completions_recover_in_one_continuous_run` starts the public supervisor with an imported result acknowledged through sequence 1 and a pending native result with its own event. The hub accepts only the ordered suffix 2–3 for the imported result and sequence 1 for the native result. Each completion receives two HTTP 503 responses before the first heartbeat. Each succeeds on its third POST after the heartbeat, with identical bytes and key across attempts. The saved session, usage and opaque error field survive. Two more imported results exercise HTTP 422 and a subsequent interrupted completion, both before the heartbeat. The test checks the refusal marker, no new work or native row on a duplicate claim for the accepted import, native SQLite settlement and no extra uploads on a fresh recovery. It compares the main snapshot byte for byte and every seeded field in the native import cursor, import revision, pending Close transcript and left-out report tables.
- `exhausted_single_pass_preserves_imported_completion_for_restart` requires a standalone recovery pass to return the second 503. Reopening the engine must replay only the completion. A further pass must remain silent.
- `native_result_reserves_its_id_even_without_event_rows` places the same ID in the import and in native pending state, then moves it to native history. Both import attempts must fail without overwriting the native result or creating a journal for it.

The tests use a quiescent database built with the local shared schema. They do not measure jitter or prove concurrent SQLite upgrades, processing of a changed snapshot, an abrupt kill during a write, side-job execution, server-side deduplication or duplicate admission while the result is still deferred. Reopening the engine simulates a restart in the same test process. The file comparison excludes SQLite sidecars.

## Work record

One delegated agent began at approximately 15:09:56 UTC on 2026-12-28 and handed off the tests and documentation at approximately 15:14 UTC. No nested agents. No builds, checks or tests were run locally. Hosted outcomes and first compile time were pending at handoff. Model time, token categories and cost are unknown for this assignment.

## Hosted result at 88d0a14

The cases above passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Ubuntu and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) on 2026-12-28. Platform-specific checks apply only on their configured hosts.
