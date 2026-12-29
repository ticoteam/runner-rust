# Synthetic release following

[Policy](../src/follow.rs) implements a development subset of the
[pinned follower](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/follow.rs).
The supervisor owns the policy and serializes all observations and attempts.
The existing [lifecycle gate](../src/lifecycle.rs) commits an attempt once
idle. Only the configured loopback test hub receives the attempt. Success
ends the run. No code is fetched, installed, started or replaced.

## Fixture contract

Use a synthetic config in a private temporary directory. Optional test
settings go under `integrations.follow`. For example,

```json
{
  "release": "0.5.4",
  "entry": "runner_support",
  "pinned": false,
  "self_update": true,
  "supervised": true,
  "drain_timeout_seconds": 600
}
```

* The default comparison version preserves the previous supervisor's
  `0.5.4`. Set `release` to `dev` for an untagged checkout. The CLI's
  development release display remains separate. A valid desired version
  must be newer. The synthetic name `next` remains available to the two
  original supervisor fixtures. It has no special ordering in `behind`.
* `pinned` or disabled `self_update` reports a pin. Setting `supervised`
  false models a blocked start. These modes need no status file.
* The hub receives `kind` on its desired and stream requests. A supported
  desired endpoint enables heartbeat `release`, `kind` and `update` fields.
  The features `runner_commit` and `runner_entry` enable an optional
  lowercase 40 or 64 digit hex `commit` and a synthetic `entry` of
  `runner` or `runner_support`. The latter is the default off a cloud
  machine. Unknown entry names suppress that field.
* An explicit empty desired version cancels a pending release. A response
  containing only features retains a preceding stream hint. This deliberate
  compatibility rule avoids losing a ready event. HTTP 404 or 405 clears
  the target and omits the release report. Transient failures keep the
  previous decision.
* Active work delays launch. The `runner_drain` feature closes turn
  admission immediately. Legacy hubs allow 1,200 seconds for new claims.
  A positive timeout has a 600 second minimum for modern hubs or 1,800
  seconds for legacy hubs. There is no timeout by default. The
  `planned_drain` feature suppresses timeouts.
* `POST synthetic/update` carries a single `release` string. The simulator
  can reply with `{"accepted":true}` or return `state` equal to `failed`,
  `blocked` or `rolled_back` with a synthetic `error`. Other refusals
  and failed requests model prelaunch deferrals. The policy writes
  `update-status.json` beside the synthetic config on deferral or failure.
  The same target observes the saved deadline after restart. A refusal
  marked blocked gets a fresh attempt on a new start.
* Synthetic status uses `target`, `state`, `error`, epoch seconds `at`
  and optional `not_before`. Deferrals advance through 120, 300, 900,
  1,800 and 3,600 seconds, capped at the last interval. Three repeated
  causes or two hours of nontransient deferrals report a block. A drain
  timeout resets the cause counter. Failure and rollback wait six hours.
  A block without a deadline can retry after ten idle minutes. An
  unresolved `updating` status becomes failed after 15 minutes.
* Fixture-only evidence allows isolation of recovery decisions. A status
  flag `updater_running` holds admission across newer targets. A status
  `disk_free` baseline or `git_lock` flag identifies a simulated cause.
  Provide a higher `disk_free` reading or `lock_cleared` in the settings
  to permit a retry. `checkout_clean` clears a dirty checkout refusal.
  A different `launcher` string permits retry of a saved launch failure.
  Settings are sampled at startup. All identifiers, diagnostics and
  observations must be synthetic.

## Evidence and remaining gaps

One delegated contributor. First recorded planning checkpoint on
2026-12-28 at 13:03:57 UTC. Initial policy and test handoff by 13:08:51
UTC. Exact start, token counts, billed cost and CPU time unknown.
No local builds or checks. The following [tests](../tests/follow.rs) passed on [x64](https://github.com/ticoteam/runner-rust/actions/runs/52302281335) and [both ARM platforms](https://github.com/ticoteam/runner-rust/actions/runs/52302281435). The [run history](development.md) records
revision-specific outcomes.

| Test | Expected observation |
| --- | --- |
| `release_order_handles_numeric_preview_segments_and_unknown_builds` | Numeric and lexical prerelease order, final tags, unknown versions, invalid targets and ties. |
| `desired_poll_negotiates_reporting_preserves_blips_and_forgets_old_servers` | Report negotiation, temporary failures, old routes, missing versus empty versions, supersession and one POST. |
| `inert_settings_leave_work_open_and_need_no_status_file` | Pin, disabled self-update and missing supervision allow claims. |
| `pinned_status_matrix_covers_retry_and_claim_decisions` | All 18 [reference cases](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support/tests/fixtures/update-status-cases.json) from the CI checkout. Requires `REFERENCE` on CI. |
| `old_and_modern_claim_windows_timeout_only_when_configured` | Old and modern drain windows, planned drain, absent timeout, the five delays, cap, restart and target reset. |
| `repeated_launch_refusals_escalate_and_quiet_a_busy_loop` | Three repeated prelaunch failures escalate to blocked without immediate retry. |
| `failed_rollback_and_interrupted_updates_obey_retry_boundaries` | Six-hour cooldown across restart and stale in-progress status. |
| `synthetic_liveness_and_repair_evidence_are_target_specific` | Simulated liveness, disk baseline, lock, launcher and checkout evidence. |

The [EveryState schedules and controls](proof_fidelity.md) still exercise
the underlying gate. They do not prove the polling wrapper, status file,
clock interactions, synthetic HTTP delivery or recovery under concurrent
writes. The original `tests/runner.rs` release tests exercise the supervisor
with a ready hint and with a quiet stream. Delay tests use virtual time.

The [synthetic Docker hold and race cases](follow_stale.md) extend this
policy with loopback sidecar observations and a main-check interlock.
The simulator has no live Docker sidecar, process locks, checkout advancement,
main-branch preparation, Git repair, real launch supervision, service
inspection or durable success receipt. It cannot resolve a lost successful
response, or establish exactly-once acceptance after a crash. It does not
probe real disk or Git state. Error wording and saved status parsing differ
from the reference. Heartbeat targets are capped at 100 bytes, and a
deferred busy status reports as waiting to satisfy the request schema.
Clock changes during a run, two-hour escalation with
changing causes, and supervisor behavior at every drain boundary remain
unverified.

## Explicit restart from the heartbeat

The measurement revision 71b658e closed admission immediately. The development follow-up gives an explicit restart its own [state](../src/supervisor/heartbeat.rs). With simulated supervision disabled, the runner keeps serving work. Otherwise it records the first request and exits when its turns finish, after the usual cleanup. While busy it sends the original UTC timestamp as `restart.since`. The ordinary field negotiation can omit that object without discarding the request.

With `runner_drain`, the existing update clock closes claims immediately and returns queued work. Without it, ordinary claims can continue while busy for up to 1,200 monotonic seconds. That deadline closes claims and leaves active turns running. A repeated request cannot extend the window. An idle runner never waits out the window. New maintenance and background jobs pause, and a competing simulated updater launch is suppressed.

* [Heartbeat unit checks](../src/supervisor/heartbeat.rs) exercise the 1,199 and 1,200 second boundaries and rollback for ten minutes.
* [Capacity checks](../tests/heartbeat_capacity.rs) keep three completions unacknowledged. A legacy hub can fill a freed place while the other two turns remain. The modern hub sees a timestamp and no more claims. [Pending admission](../tests/drain_start.rs) checks two already granted starts and measures from the first restart request.
* [Idle restart](../tests/runner.rs) toggles simulated supervision while offering identical work. No real supervisor or installer runs.

These tests leave open a main-branch update already running, transitions between old and new drain support while a restart is pending, and a restart while a non-repeatable background job outlives all provider turns.
