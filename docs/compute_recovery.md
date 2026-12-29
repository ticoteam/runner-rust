# Compute recovery and assignment changes

This supplement updates [the compute coverage and limits](jobs.md). The comparison uses the
[pinned jobs implementation](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/jobs.rs).
The coordinator owns transport integration and all CI run links. The cases below are in
[tests/compute_recovery.rs](../tests/compute_recovery.rs). Their results remain unverified
until the coordinator records the run.

## Recovery sequence

The supervisor gives the worker a start callback. A matching completed record returns the saved
body directly. A matching unfinished assignment becomes a durable `runner_restart` failure.
A restartable simulated Docker job waits for an explicit clean probe before reporting that
interruption. New work prepares the folder before asking to start. Losing the start reply
leaves no new execution intent. Once the callback permits execution, an assigned job saves
its intent before launching the command. A completed job replaces that intent with a receipt.

The reporting guard retains the job lock and includes the assignment in `compute_running`
during retries. The job sends no progress at that stage and no longer holds back a restart.
Dropping the guard permits an acknowledgment to remove the record and usually the folder.
A restartable interruption retains the folder for the next assignment. The latest complete
listing fences late job fetches, and a malformed list fails before cancellation or pruning.

| Reference behavior in jobs.rs | New case | What it exercises |
| --- | --- | --- |
| Lines 530–559, 676–755, 1331–1395 | lost_start_reply_and_lost_end_reply_have_different_recovery | Retry before intent, saved output and body replay, exclusion during report, heartbeat visibility, cleanup on acknowledgment |
| Lines 336–394, 702–714 | stopped_while_awaiting_start_never_runs_or_renews_a_new_assignment | Superseded start request, no output effect, old stop and acknowledgment refused, current 404 cleanup |
| Lines 336–394 | malformed_lists_cannot_prune_and_inactive_stop_has_a_receipt | Invalid assignment, wrong stop type, duplicate ID, stop on an idle assignment, withdrawal before delayed admission |
| Lines 595–641, 676–701 | start_refusal_and_preparation_failure_cannot_launch_a_process | Malformed input before callback, explicit refusal, stopped receipt replay |
| Lines 12–18, 654–681, 851–853 | legacy_reruns_in_place_without_a_restart_hold | Unassigned jobs rerun in place while closing, NUL removal in log, refusal to overwrite an assigned record |
| Lines 566–590, 1721 onward | restartable_docker_waits_for_clean_simulated_probe_before_recovery | Aborted worker, simulated residue blocks recovery, retained folder after clean probe and acknowledgment |
| Lines 487–529, 1397–1464 | killed_worker_loses_its_child_and_replays_the_interrupted_assignment | Linux only. Kill a disposable test harness with a fixed sleep child, observe child exit or zombie state, reopen the same state directory and replay the interruption |

## Boundaries

Linux requests a parent-death signal for the direct synthetic command. The hard-exit fixture
requires procfs and the ordinary Rust test harness. It observes that the child stopped executing.
It does not establish reaping by an external init process, descendant cleanup, detached session
cleanup, or termination of Git helpers after a hard exit. Other platforms and actual machine
power loss remain unverified. A clean synthetic Docker reading stands in for a real sweep.
No daemon access, live accounts or arbitrary command execution are involved.

The lock covers each execution and the reporting guard separately. The supervisor serializes
ownership by job ID across that handoff. An acknowledgment retires the local record, so duplicate
suppression after retirement depends on the hub withdrawing the assignment. An unassigned
legacy request has no generation to fence. A stale legacy response cannot be distinguished
from a newer legacy response for the same ID. Transport timing and real storage faults are
outside these component tests. Assigned end keys remain deterministic in this experiment.
The reference instead stores a generated key alongside the body. No production removal is proposed.

The compute recovery agent started on 2026-12-28 at 12:15:23 UTC. Code and seven test cases
were ready for the coordinator at 12:20 UTC. Review identified a fresh start post occurring
before receipt recovery and an unconditional stop by ID after a delayed response. Recovery
now precedes the start callback and callers can scope a stop to the assignment. No local
builds, tests, lint or benchmark runs by this agent. Model time, waits, token and cache
breakdown, and cost are unknown.
