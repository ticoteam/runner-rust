# Concurrent synthetic release checks

Assignment 130 extends the [release policy](follow.md) and [earlier race tests](follow_stale.md).
The reference is [runner-rs/src/follow.rs at c4cf6bd11319fd042c6d2156ad8bdc991ba35327](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/follow.rs).
One delegated contributor, no child agents. On 2026-12-28 the first recorded
clock reading was 16:49:24 UTC. Seven test drafts were in place at 16:52:38
UTC and the eighth at 16:53:27 UTC. Documentation was ready for handoff
by 16:54:12 UTC. Exact start, first compile, test
duration, CPU time, token usage and cost are unknown. No local builds,
tests, lint or formatting. All eight outcomes await central GitHub Actions.

## Decisions

[Policy](../src/follow.rs) still admits one launch at idle. A check captures
its owner's identity and decision revision before requesting status.
The caller can await the request separately and then return the answer to
the same policy. A prior runner's check cannot complete on a replacement
instance. An older check can add evidence that Docker is changing
containers. Only a fresh answer may clear that hold. Acceptance ends
the synthetic run, including Docker HTTP 409.

A replacement before idle gets a fresh drain timer. Same-target polls keep
the timer. The pin protects the new target from a late timeout but can
retain the earlier start time during continuous draining. Giving each new
target a full interval here is a deliberate difference. Repeated changes
can extend a drain. After idle commitment, the original release stays on
the wire. The policy retains the most recent replacement and reconsiders
it after refusal. A queued terminal response cannot retire a later hold.

An idle launch rechecks the native fixture or Docker hold on disk. A saved
native `updater_running` flag closes admission even before the first poll.
On a failed native POST, a changed status file takes precedence over the
refusal. If the retry file cannot be saved, the current policy retains
the cooldown and retries the save when the file slot becomes available.

## Evidence map

Each row names a [local integration test](../tests/follow_races.rs) and the
exact comparison cases under `follow::tests` at the pin. The tests use
temporary directories, loopback HTTP, one-shot response channels and
virtual time for drain deadlines. Rows marked extension add schedules or
faults beyond those directly asserted by the named cases.

| Local test | Pinned cases | Observable assertion |
| --- | --- | --- |
| `delayed_idle_cannot_reopen_an_accepted_launch` | `a_check_that_ends_after_the_update_started_leaves_it_running` | A blocked GET returns idle after acceptance. Exactly one release was posted and both busy and idle claims stay closed. Includes 409. |
| `late_restart_survives_a_lost_reply_and_policy_restart` | `a_docker_restart_seen_by_a_stale_check_still_holds_claims`, `a_docker_runner_holds_work_until_the_updater_reports_how_an_unsettled_update_ended` | A late restart after HTTP 502 restores the gate. Old responses, an earlier tag and a missing prefix cannot clear it. A matching rollback on a fresh policy can. |
| `queued_terminal_cannot_clear_a_later_restart_on_refusal` | `a_docker_restart_seen_by_a_stale_check_still_holds_claims`, `a_docker_runner_holds_work_until_the_updater_reports_how_an_unsettled_update_ended` | Extension for a replacement's earlier healthy response crossing a delayed uncertain response. Only a later matching outcome releases the hold. |
| `replacement_has_its_own_drain_and_stale_checks_cannot_restart_it` | `a_drain_timeout_never_clears_a_newer_pending_update`, `unfinished_drains_release_claims_on_the_short_schedule_and_reset_after_a_new_release` | Extension for a fresh drain interval on replacement. A late decision cannot revive a deferred update. The existing unit test `a_timeout_cannot_cancel_a_newer_drain_or_launch` directly delivers the obsolete timeout. |
| `refusal_preserves_latest_replacement_and_original_cooldown` | `a_failed_update_waits_and_a_due_one_starts_once_idle`, `a_drain_timeout_never_clears_a_newer_pending_update` | Extension with two replacements after idle commitment. Failure stays bound to the original tag across restart. Only the latest replacement proceeds. |
| `failed_post_cannot_erase_a_live_replacement_status` | `a_live_updater_holds_even_with_stale_status_or_a_new_target_and_a_dead_one_can_retry` | Extension with a fixture status change while the POST is outstanding. A simulated active updater survives failure and restart. |
| `idle_rechecks_saved_holds_before_posting` | `a_live_updater_holds_even_with_stale_status_or_a_new_target_and_a_dead_one_can_retry`, `a_docker_runner_holds_work_until_the_updater_reports_how_an_unsettled_update_ended` | Extension for evidence saved between the initial check and idle. Both paths suppress the POST. |
| `unwritable_deferral_retains_the_retry_deadline_until_repaired` | `unfinished_drains_release_claims_on_the_short_schedule_and_reset_after_a_new_release`, `every_native_prelaunch_failure_defers_and_releases_claims` | Extension with a directory blocking the retry file. Work resumes, then storage repair preserves the original deadline and count. |

## Limits

The supervisor still serializes checks and attempts. The integration tests
overlap HTTP requests through the same policy interface. They do not prove
supervisor scheduling, job-close counts, EveryState coverage or concurrent
filesystem writers. The status comparison before a write is not atomic.
A failed write can lose its in-memory cooldown on restart. There is one
durable native status slot and no durable successful launch receipt.
Temporary network ambiguity and process death can still lose a decision.
An HTTP 502 models a lost reply. The simulator does not execute real
updaters, inspect process locks, prepare main, move checkouts, install
releases, run Docker or restart services.
