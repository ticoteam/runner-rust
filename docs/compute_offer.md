# Plain compute jobs and synthetic resource limits

This extends [compute recovery](compute_recovery.md) for assignment 85.
The comparison follows the pinned
[probe policy](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/job_probes.rs),
[scope selection and Docker exclusion](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/jobs.rs#L650-L669),
[slice checks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/turn_limits.rs#L218-L239)
and [heartbeat capabilities](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L120-L180).

## Local fixture

For the synthetic runner only, the following fragment of the temporary configuration
describes an 8 GiB work slice. It assigns 1 GiB to simulated turns. The fixture
asserts the job user cannot reach Docker.

```json
{
  "integrations": {
    "compute_jobs_v2": {
      "work_bytes": 8589934592,
      "turn_bytes": 1073741824,
      "docker_access": false
    }
  }
}
```

The [resource policy](../src/jobs/resources.rs) accepts only local fixture
readings. Only Linux advertises `compute_jobs_v2`, and only when the hub
enables `readiness_compute_jobs` and the plain probe passes. The absence of
the fixture, `null` and `false` retain the earlier synthetic 32 GiB reading
and v1 behavior. The runner now reports plain isolation as unproved in
these cases. The old work size alone provided no evidence about Docker access.

* Positive `work_bytes` represents a bounded slice, including a finite process
  limit and no swap. Positive `swap_bytes` or `pids_max` set to zero simulates
  an invalid slice. A missing Docker reading, `docker_access` set to true,
  or `separate_user` set to true prevents the plain offer.
* A Docker fixture needs the work slice, `docker_access` set to true and
  positive `docker_bytes`. Nonzero `residue` prevents admission until a
  clean reading. Only one assigned Docker job can hold the worker.
* The [job registry](../src/jobs.rs) reserves requested memory under the
  registration lock before preparing a new assigned job that requires a scope.
  The available budget excludes `turn_bytes` and current reservations. Excess
  requests are deferred without a start post. Cancellation, completion and
  start failures drop the registration. An absent memory request defaults
  to 1 GiB in this fixture. Unassigned legacy jobs and v1 plain jobs on an
  unproved worker keep their existing behavior.
* `scope_failed` models loss of the required limit after placement. The
  runner records a failed receipt before any command or output action.
  Replaying an existing receipt or stopping before launch needs no reservation.
  Fake commands retain the fixed allowlist and cleared environment. Only
  Docker jobs receive the synthetic Compose project name.

## Evidence

Run `cargo test --locked --test compute_offer` on a trusted standard public
GitHub-hosted Linux worker. Outcomes were pending at handoff. All cases are
in [compute_offer.rs](../tests/compute_offer.rs).

| Case | Evidence sought |
| --- | --- |
| plain_requires_both_slice_and_docker_exclusion | Missing, unsafe and malformed readings, v1 fallback, Docker rejection and residue |
| work_slice_reserves_before_start_and_releases_on_cancellation | One start stalled at the callback, another denied before setup, exact-fit reuse after cancellation and normal exit |
| lost_scope_fails_before_output_and_replays_the_failure | No output effect, saved failure survives restored probe |
| managed_offer_needs_the_hub_signal_and_local_proof | Linux process and loopback hub, feature off, fixture absent, successful v2 heartbeat and assigned plain execution |
| unknown_list_retries_without_v2_and_keeps_v1 | Unindexed 422 removes v2 first and retains v1 |
| managed_docker_offer_and_memory_gate_reach_job_start | Docker-only readiness and Compose name, plain-only Docker refusal, oversized job deferred without start |

## Gaps and accounting

The reservation is a conservative simulation. The reference enforces kernel
limits and relies on placement by the hub. There is no live accounting of turn
memory, kernel OOM handling, cgroup delegation, real Docker access test, daemon
configuration check, cloud exception for uncapped Docker, object inventory or
cleanup. A single access reading represents sockets, ports, CLI and privilege
checks. The fixture omits asynchronous probe scheduling and timeouts. No
host isolation guarantee follows from the simulated probe. Direct component
tests using legacy `Jobs::probes` keep their synthetic Docker gate without
reservations. No production feature removal is proposed.

One contributor started around 14:55 UTC on 2026-12-28. Code and tests were
handed to the coordinator at approximately 14:59 UTC. No local builds,
tests, formatting, lint, benchmarks or nested agents. Hosted outcomes,
model time, token and cache breakdown, waits and cost were unknown at handoff.

At fff8bce the [hosted x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) passed, including these cases. [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52321809249) passed their platform suites. Linux-only cases do not run on macOS.
