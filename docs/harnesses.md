# Synthetic harness maintenance

The fixture manager models the public [harness contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/harness_tools.rs) with version strings. No install method runs. A version becomes visible when a snapshot changes. The runner never looks up a system executable, changes PATH, downloads a package or launches a login flow in this module.

## Reproduction

Use a fresh temporary synthetic configuration and the existing loopback test hub. Put this object at `integrations.harnesses` in the configuration. The manifest keys must match their declared IDs. Omitting the whole object disables maintenance and action polling.

```json
{
  "manifests": {
    "claude-code.toml": "id='claude-code'\nname='Fixture'\nhost='claude'\nexecutable='fixture'\nproviders=['lab']\n[install]\nmethod='npm'\npackage='fixture'"
  },
  "owned": true,
  "needed": ["claude"],
  "fixtures": {
    "claude-code": {
      "external": "1.0.0",
      "latest": "2.0.0",
      "versions": ["1.0.0", "2.0.0"],
      "probe_output": "fixture 2.0.0"
    }
  }
}
```

An initial `managed` version seeds a new slot only once. An `external` version represents a person's copy. On owned computers the managed copy takes precedence once activated. Elsewhere the external copy wins. The manager accepts the selected release as the simulated probe result unless `probe_output` is specified. In that case the manifest's version parser must return the selected version. A mismatch or incompatible release leaves the old copy visible. A broken latest release can fall back to a compatible entry in `versions` for npm installs and owner updates. Daily checks hold a broken update.

`needed` adds fixed requirements and signals a known inventory. Omit it to defer removals until the first successful assignments list. Primary, configured fallback and task-model runtimes override off choices. Optional `defaults` and `gateway_runtime` obey owner choices. `default_runtime` is optional when no runtime is required. Use a new fixture directory for unrelated experiments. A single supervisor writes `harness-state.json` alongside the configuration. Doctor can reconstruct status using this file and current synthetic account observations.

Each tick reads `runner-harness-actions` using the loopback Hub. A response may include `choices` keyed by manifest ID and an `actions` list with `id`, `harness` and `action` fields. Supported actions are `pin`, `unpin` and `update`. Choice changes, action IDs, staged releases and ordered receipts share one atomic snapshot. The first failed POST to `runner-harness-actions/{id}/report` stops delivery until a later tick. A replay uses the same idempotency key. Single-file persistence keeps the action and its outcome together across process restarts. An in-memory queue alone could lose terminal reports.

## Evidence and limits

Run `cargo test --locked --test harnesses -- --test-threads=1` in the coordinated GitHub-hosted workflow on a trusted revision. Tests use synthetic seconds, disposable directories and an ephemeral loopback listener. All rows below are authored and pending central verification at handoff.

| Behavior | Integration test in `tests/harnesses.rs` |
| --- | --- |
| Inventory, defaults, opt-outs and delayed removal | `assignments_protect_required_tools_and_removal_waits_for_inventory_and_idle` |
| External precedence, npm fallback, owned wake, held tip, authentication | `owned_fallback_and_npm_recovery_do_not_replace_a_personal_copy` |
| Probe failure, exponential retries from 60 to 1,800 seconds, recovery | `malformed_probe_keeps_external_fallback_and_install_retries_are_bounded` |
| Daily updates after one quiet hour or 48 hours of waiting and an idle host | `daily_switch_waits_until_cold_or_two_days_but_never_switches_while_busy` |
| Pin cancellation, explicit update, unpin and restart | `pin_cancels_daily_update_and_an_owner_update_moves_the_pin` |
| Rejections and fixed 1,800-second update backoff | `refused_actions_and_a_failed_update_leave_the_existing_version_intact` |
| GET, POST, duplicate action, retry after HTTP 503, stable replay key | `terminal_receipt_replays_after_restart_and_repeated_action_is_inert` |

A sampled busy-host set controls activation. An unknown active host can hold every switch. No test establishes the real-time boundary for a turn beginning during a network request. The clock advances in whole seconds and one synthetic preparation runs per tick. Owned startup checks require a wake signal. Configured gateway defaults substitute for server-side gateway discovery. The fixture accepts only boolean choices, validates release labels and requires a matching compatible probe. The reference can accept a differing reported version. The manager coalesces same-harness updates and completes each request. Receipts and seen IDs assume bounded, disposable workloads. An indefinitely rejected receipt stalls later reports. Changing or removing catalog IDs while actions are pending remains untested.

Actual package resolution, installation paths, executable switching, fork races, stale-directory cleanup, script prerequisites, binary checksums, environment propagation, filesystem permissions and platform-specific behavior remain unproved. The authenticated field comes from synthetic runtime readiness. Harness reports alone do not establish admission or end-to-end turn parity. No performance or first-compile result was measured by this contributor.

## Work record

One delegated contributor began at 2026-12-28 12:30:55 UTC and finished the implementation, seven tests and documentation at 12:36:29 UTC on the same date. Elapsed time was 5 minutes 34 seconds. Central formatting and verification are tracked separately. There were no local builds, local test attempts, nested agents or manual interventions in this workstream. Model duration, waits, cache reads, cache writes, uncached input, output tokens and cost are unknown.
