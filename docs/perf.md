# Synthetic performance diagnostics

[Pinned diagnostics](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/perf.rs) informed the report contracts in [src/perf.rs](../src/perf.rs). The fixture uses a fixed epoch, two simulated cores, a fabricated process and two labels for the same simulated disk. The active count comes from synthetic turns. These numbers cannot measure runner overhead. Benchmarks need independent measurements.

Each runner owns its switch so one test hub cannot enable reports for another. The [heartbeat flag](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1132) must be true. The first enabled tick sets a baseline. Every minute the worker sends the latest sample and any retained samples to the loopback hub at `runners/performance`. A change of consent cancels pending work and clears the baseline and queue immediately. This can start a new interval sooner than the reference's periodic consent check. An in-flight request may already have reached the hub.

The [desired response](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/follow.rs#L1022) independently gates the four-field `load_snapshot` on [start](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/start.rs#L412) and [completion](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2250). No process baseline is needed for this field. The capability alone cannot enable diagnostics.

## Evidence

These are partial matches to the reference assertions. Outcomes were unknown at handoff. See the coordinated verification job for the revision and results. The targeted command on a trusted GitHub-hosted Ubuntu 24.04 x64 worker is `cargo test --locked --test perf`.

| Pinned test | [Rewrite test](../tests/perf.rs) | Evidence sought |
| --- | --- | --- |
| `high_level_snapshot_needs_no_cpu_baseline_and_names_no_processes` | `instant_load_and_interval_reports` | Exact snapshot and interval keys, nulls, rounding, disk deduplication |
| `snapshots_require_diagnostics_and_server_support` | `snapshot_opt_in_and_capability` | Both switches and isolation across runners |
| `raw_mac_swap_does_not_enter_diagnostic_fields` | `swap_by_platform` | Linux diagnostic fields and raw swap on both systems |
| `process_names_are_base_names_and_never_arguments` | `executable_groups_and_ranking` | Label stripping, grouping, limits, sort ties and CPU cutoff |
| `proc_stat_cpu_and_meminfo_parse` | `linux_counters_and_pressure` | Process deltas, memory and swap units, CPU and PSI fields, malformed inputs |
| `mac_ps_and_vm_stat_parse` | `mac_counters_and_pages` | CPU clock formats, page accounting and fractional swap units |

Additional regressions cover the following behavior.

- `baseline_resets_and_cpu_precedence` exercises elapsed time, PID reuse, counter resets, aggregate CPU and fallback limits.
- `separate_container_scopes` checks fractional quota, reclaimable cache, host fallbacks, independent pressure sources and memory limits.
- `admission_has_its_own_one_second_cache` checks the cache lifetime independently of diagnostic consent. Admission enforcement and concurrent pressure scheduling require separate integration evidence.
- `report_retry_order_and_rejected_batches` checks ordered retention of ten samples, fresh baselines after reset, success and 409/422 discard. `unsupported_endpoint_suspends_sampling_and_requires_new_baseline` covers ten minutes of suppression on 404/405. These cases inject response statuses directly.
- `loopback_reports_one_interval_then_cancels_a_stalled_post` drives the worker with simulated time and a stalled loopback endpoint. Supervisor negotiation, ack replay and production transport remain outside this test.

## Boundaries and work record

Fixtures were chosen over host inspection to keep machine data out of the experiment. The parsers take fabricated strings only. The executable field accepts a label, never a command line. Responses carry no PID, command arguments, environment, raw counters identifying a process, paths or file contents. No native process enumeration, host reads, system utilities, OS-specific sampling cost, persistent diagnostic queue or operational logging was tested. Malformed numeric fields can be rejected earlier than in the reference. Unsupported platforms and behavior under real resource exhaustion remain open.

One contributor worked from 12:23 to 12:29 UTC on 2026-12-28, overlapping the lead. No nested agents, builds, local checks or test execution. One edit was reapplied after concurrent formatting. First compile, first passing run, retries in CI, model time, wait time, uncached input, cache reads, cache writes, output and cost were unknown at handoff.
