# Memory pressure before a turn starts

Assignment 131 compares the pinned [start decisions](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/start.rs#L191-L254)
and [memory admission tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L793-L952)
with the Rust supervisor.

## Decision

The supervisor previously used the Linux thresholds on every platform.
[MemoryReading::for_admission](../src/perf.rs) selects memory and PSI
readings from the synthetic `integrations.memory` fixture only on Linux.
By default it uses the compilation target. A fixture may set `platform` to
`linux` or `darwin` to exercise either branch on the same worker. A missing
sample allows a start while preserving the previous threshold state.
This choice leaves diagnostic memory snapshots and the advertised OS unchanged.

Each [supervisor schedule](../tests/memory_admission.rs) runs the development
CLI with `run --once`, a temporary configuration, a fake Claude process and
an ephemeral loopback hub. The hub updates the configuration atomically and
sends a capacity notice. A heartbeat witnesses the next maintenance pass.
Managed attempts arrive with a reservation. The hub waits for the heartbeat
before replying to a reported memory wait. Older attempts have no reservation
field, so renewal requests advance their readings instead. A stop comes from
the renewal response. Each schedule checks a single completion and the
acknowledged event count. Successful starts must produce one capture and the
synthetic reply.

## Evidence

| Pinned test in `execute/tests.rs` | Rust checks | Outcome at handoff |
| --- | --- | --- |
| `memory_pressure_holds_legacy_starts_and_a_stop_still_wins` | `legacy_renews_through_the_hold_and_recovers_without_a_grant` waits at 85% and 80% and starts at 79.9%. `legacy_missing_reading_allows_a_held_claim_to_start` removes the sample. `legacy_stop_interrupts_a_held_claim_without_starting` checks the stop text with no start, event or capture. All three forbid place requests. | Pending |
| `memory_pressure_parks_a_granted_start_until_memory_recovers` | `recovery_replaces_the_original_reservation_after_two_memory_waits` checks 98% and 82% wait reasons, renewal and a fresh request at 79%. `reporting_a_hold_returns_only_the_unallocated_permit` uses two admitted workers at the placement API. The hub observes one free permit before replying and the allocated peer still has its grant. | Pending |
| `macos_memory_never_parks_a_turn_even_with_a_previous_hold` | `macos_bypasses_both_linux_holds_before_reacquiring` changes a held Linux fixture to Darwin with 98% memory and 25% PSI. The next request asks for a grant. `admission_uses_native_platform_for_an_unlabelled_fixture` checks the target default. | Pending |
| `linux_psi_at_10_holds_start_below_85_mem_and_clears_below_5` | `psi_waits_report_memory_and_clear_below_five` holds at 12% and 7% PSI, reports 70% memory both times and resumes at 4% PSI. [Placement](../tests/placement.rs) covers the exact 10% and 5% boundaries in `independent_pressure_thresholds_survive_missing_samples`. | Pending |
| `an_older_server_can_still_park_a_local_memory_wait` | Existing `pressure_releases_a_grant_and_negotiates_older_wait_reasons` checks the 422 fallback, returned permit and fresh grant. | Existing coverage, no new result claimed |

[Pressure rechecks](pressure_recheck.md) track acknowledged fallback,
allocation, delayed grants and keyed retries separately. The peer check
observes permits, leaving concurrent provider output under pressure unproved.
The synthetic OS change exercises the admission branch. Native macOS
execution requires the hosted platform run. No test samples host memory,
drives real pressure, or establishes production sampling latency. The
supervisor updates on maintenance passes and notices. The reference can
recheck readings directly during admission.

## Work record

One delegated contributor began around 16:56 UTC on 2026-12-28. The first
clock observation was 16:57:21 UTC and handoff was at 17:01 UTC. There were
no nested agents, human interventions or local builds, tests, formatting
or lint runs. The coordinator owns the supervisor call site and hosted
verification. The targeted GitHub-hosted checks are
`cargo test --locked --test memory_admission` and
`cargo test --locked --lib admission_uses_native_platform_for_an_unlabelled_fixture`.
First compile, first passing turn, retries, model time, waits, uncached
input, cache reads, cache writes, output tokens and cost are unknown.
