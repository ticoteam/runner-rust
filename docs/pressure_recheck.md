# Memory pressure between admission and process launch

Assignment 111 compares [start admission](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/start.rs)
and the [execution tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs)
with the synthetic Rust runner.

## Where a turn waits

- Before acknowledgement, [Start](../src/placement.rs) rechecks the latest
  reading when a requested place arrives. If pressure rose during the request,
  the turn gives back its local permit, forgets the grant and reports the wait.
  A stop in that response ends admission, including when the hub accepts only
  the older wait reason.
- After acknowledgement, a [cold launch](../src/turn.rs) retains the local
  permit. The turn waits for a recovery notification or a control change.
  Renewal continues independently. A failed spawn leaves the allocation flag
  clear, so a replacement checks the reading again after preparation. Neither
  wait sends a new place request or a second acknowledgement.
- Successful launch or warm reuse marks the turn allocated. Pressure no longer
  delays that turn. An explicit hub refusal can still require a new place
  and a keyed start retry. Both requests carry the allocation flag.

## Schedules

The [Linux executable tests](../tests/pressure_recheck.rs) use one local slot,
a temporary state directory and an HTTP hub on loopback. The hub injects
readings at specific request boundaries. The tests use the isolated Python
Pi fixture and a deliberately missing Claude child. The latter makes an
unwanted spawn attempt observable through activation of the Pi replacement.

| Pinned execution case | Local test and expected evidence | Outcome |
| --- | --- | --- |
| Memory rise during a grant and stop before launch | `pressure_during_grant_releases_the_slot_and_honors_stop` checks the returned permit at 98%, no activation, no start and one interrupted result. | Pending |
| `lazy_claude_checks_memory_after_waiting_for_cold_start_until_it_really_spawns` (partial) | `stop_during_acknowledged_cold_start_prevents_a_spawn` raises pressure in the start response and stops on renewal. The replacement never activates and the result includes the stop reason. | Pending |
| `acknowledged_unallocated_fallback_waits_only_on_local_memory` | `acknowledged_fallback_keeps_its_slot_and_waits_locally` raises pressure during replacement activation. Two renewals witness the occupied slot at 98% and 82%. At 79% Pi completes with just one place request and one start. | Pending |
| `execute_holds_its_claim_when_memory_rises_after_primary_harness_start` and `execute_holds_its_claim_when_memory_rises_after_fallback_harness_start` | `allocated_primary_and_fallback_keep_their_permit_through_completion` checks both Pi routes with 98% pressure from the first start request through completion. Each route requests one place without a wait reason. | Pending |
| `fallback_start_waits_again_when_pressure_arrives_after_its_grant` | `allocated_primary_and_fallback_retry_without_a_memory_wait` adds a hub `start_wait` refusal and a denied place to both routes. The next two place requests report the allocation. The retry changes the key and keeps the start body identical. | Pending |

## Limits and handoff

The disabled Claude fixture exercises a primary that cannot start. It does
not model the reference server's dated login hold. The injected readings
model Linux only. The macOS bypass, a serialized shared-login queue,
host sampling and an actual provider's cold launch remain unproved.
Existing [placement tests](../tests/placement.rs)
cover pressure thresholds, older wait reasons and lease loss separately.

One contributor started at 16:00 UTC on 2026-12-28 and handed off at
16:06 UTC. There were no nested agents or local builds, tests, lint or
formatting runs. First compile, passing turn, retries, timing breakdown,
token usage and cost remain unknown at handoff. The coordinated
GitHub-hosted workflow can run `cargo test --locked --test pressure_recheck`
on Ubuntu 24.04.
