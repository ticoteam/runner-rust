# Stale release checks and synthetic Docker holds

Assignment 121 extends [the existing policy](follow.md). The observable
reference is the [pinned follower](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/follow.rs).
One contributor began work around 2026-12-28 16:28 UTC, with the first
recorded clock reading at 16:28:11 UTC. At 16:33:11 UTC the policy and
seven test cases were drafted. No child agents, local builds, checks,
formatting or tests. Compilation, test outcomes and timings await central
GitHub Actions verification. Model usage, cost and active CPU time are unknown.

## Fixture contract

Set `integrations.follow.kind` to `docker` in a synthetic temporary
configuration. Both desired polls and stream hints use the configured
loopback hub's `GET /api/v2/synthetic/update/status`. The existing
`POST /api/v2/synthetic/update` still sends only a release string in
the `release` field. A Docker conflict (409) means the simulator already
accepted the attempt. Other HTTP failures reopen admission and record a
failed attempt. The native path keeps its prelaunch retry schedule.
Set `integrations.follow.sidecar` to false to model a missing updater.
A desired answer can include `main_busy: true` to keep an idle launch
pending until the next answer clears it. No main checkout is contacted.

For example, a status response can report a container transition.

```json
{"state":"uncertain","to":"v2.0.0","message":"synthetic restart pending"}
```

The [sidecar policy](../src/follow/docker.rs) holds work for `restarting`
or `uncertain` even when pinned or current. It stores `{"to":"v2.0.0"}`
in `docker-update-hold.json` beside the synthetic configuration. A
matching `healthy`, `failed` or `rolled_back` result must name the exact
saved tag, including its prefix. An inaccessible or malformed file closes
admission. A failed save retains the hold in memory and retries on later
observations. A failed removal leaves the gate closed. A pull alone blocks
temporarily when it matches a due release. A healthy result for a newer
image that still reports an old version suppresses repeated launches.
Disk errors can retry when the synthetic free-space reading exceeds the
status baseline. Neither configured drain timeouts nor planned drains
cancel Docker updates.

Native fixtures can set `integrations.follow.updater_check_error` to true
to model failure to determine updater liveness, or `updater_running` to true
to model a running updater independently of status readability. Malformed,
non-object, non-regular or oversized status data defer the native attempt.
If the status cannot be replaced, its cooldown is kept in memory.

## Evidence

These [unit tests](../src/follow/races.rs) target the [policy](../src/follow.rs)
used by the [supervisor](../src/supervisor.rs). All seven are pending CI.
The race tests capture a decision revision and deliver its result after a
newer transition. This fixes the event order without thread timing.

| Test | Reference behavior under comparison |
| --- | --- |
| `late_checks_preserve_launch_and_reinstate_a_lost_restart` | A late idle check leaves a running launch unchanged. A late restart after launch failure closes claims. A stale terminal answer cannot retire that hold. Includes 409 acceptance and 502 failure. |
| `a_timeout_cannot_cancel_a_newer_drain_or_launch` | Timeout completion respects a newer pending release and an idle launch commitment. |
| `main_check_delays_idle_launch_and_docker_skips_busy_timeout` | A release waits for main preparation. A prolonged Docker drain keeps claims closed. |
| `only_the_named_outcome_ends_a_hold_across_restart` | Holds survive restarts, missing status, an earlier release and tag-prefix mismatches. All three terminal states release matching holds. |
| `failed_save_retries_and_bad_or_unremovable_holds_stay_closed` | In-memory hold recovery, storage repair while offline, failed removal and malformed saved holds. |
| `no_hold_keeps_claims_open_on_unavailable_or_failed_sidecar` | Offline, HTTP refusal, disabled sidecar, pull, terminal outcomes, release mismatch and disk recovery. |
| `malformed_native_status_and_probe_failures_defer_without_starving_work` | Unreadable status, write failure and repeated simulated liveness failures yield bounded backoff without a launch. |

## Remaining gaps

The supervisor serializes observations. These tests exercise the policy
boundary directly and do not prove concurrent network or filesystem
behavior, multi-process locking or recovery after abrupt power loss.
There is one status read per check. The Docker kind is reported in heartbeat
fields while existing desired and stream queries keep their host kind.
The synthetic endpoint retains the explicit acceptance flag and an
accepted launch ends the run. Missing disk baselines, status wording,
launcher arguments, service managers, live Docker, real updater processes,
main preparation and Git repair are outside this evidence. No release,
installation, enrollment, credentials or external services are involved.
