# Compute, side jobs, repositories and worktrees

These modules implement the synthetic experiment for [the pinned runner](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs). Only the coordinator executes CI. The first jobs compile was reported successful at 11:23 UTC. The evidence below identifies tests, with actual outcomes and run links tracked by the coordinator. Missing evidence is unverified.

## Compute

| Reference behavior | Local implementation | Evidence in tests/jobs.rs |
| --- | --- | --- |
| jobs.rs admission and lists | A private file lock excludes duplicate assignments. An in-memory registry serializes admission with restart holds. Reassignment, stop requests and disappearance notify the individual task. The heartbeat lists up to 64 ordered active assignments. | restart_hold_reassignment_and_stop_are_per_job |
| jobs.rs recovery, assignment fencing, cleanup | A synced JSON intent precedes execution. Completion replaces the intent atomically. A matching acknowledgment consumes the receipt and a restartable interruption retains its folder. Complete heartbeat lists collect obsolete private directories and records. | receipt_survives_restart_and_replays_until_matching_ack |
| jobs.rs watch and gitrun.rs cancellation | Five-second watchdog, 25-minute lease timeout, wake gap check, separate process group, cancellation guard, bounded logs and TERM/KILL escalation. An interrupted intent becomes a runner_restart failure on recovery. | missed_lease_and_cancelled_future_never_repeat_command |
| jobs.rs limits and job_probes.rs | Explicit probe values control v2 readiness, exclusive Docker admission and residue refusal. Synthetic memory use is 1 MiB. Simulated disk pressure picks the largest quota overrun, then Docker, then largest folder. | simulated_docker_gate_pressure_and_limits |
| jobs.rs files and logging | Bounded base64 gzip tar input, regular files and directories only, staged checkout overlay, compressed output and a shared 16,000-byte tail. | archive_round_trip_tail_and_literal_arguments |
| sidejobs.rs | Importers and Close each have a real inert local child. The clock, hints, Close availability, failure and restart inputs are injected. Poll every 60 seconds until both consecutive observations support push hints, then every 300 seconds or on hint. Preserve assignments on a transient poll failure, clear on 403. Simulate reports to the original status routes. | importer_hints_recovery_and_crash_reports |

The caller owns heartbeat sequencing, start acknowledgment, lease renewal and receipt upload. The local API accepts an existing private temporary directory. Input includes `id`, `command` and optional `assigned_at`, `restartable`, `hours`, `memory_gb`, `disk_gb`, `docker`, `files_base64` and a paired `repo` and `revision`. Accepted commands are `echo TEXT`, `sleep INTEGER_SECONDS`, `true`, `false`, `exit 0`, `exit 1`, `env` (only the job identifier and optional compose project), `cat RELATIVE_FILE` and `output RELATIVE_FILE TEXT`. No shell interpreter receives these strings.

## Repository fixtures

| Reference behavior | Local implementation | Evidence in tests/jobs_worktrees.rs |
| --- | --- | --- |
| repositories.rs naming, repo_safety.rs, safegit.rs | Parse repository names and common Git addresses separately from transport. Restrict fixture transport to private local repositories and a cleared environment. Reject traversal, registration mismatches, special files, linked paths and changed configuration. | naming_and_confined_paths, base_fast_forward_attach_and_config_change_refusal |
| job_repo.rs | Fetch one exact revision with depth one into an isolated staged checkout. No remote, no retained fetch metadata. | revision_checkout_is_shallow_detached_and_local |
| repositories.rs, fetchrepo.rs, gitlocks.rs | Create a private source, bare mirror and managed base. Fetch under a per-repository lock. Only fast-forward a clean default branch. Changed configuration is preserved for inspection. | base_fast_forward_attach_and_config_change_refusal |
| worktrees.rs and worktrees/cli.rs | Task and link registration, resumable initialization, explicit setup retry, branch and reverse registration checks, attach and inspection. | setup_retry_preservation_and_restore, base_fast_forward_attach_and_config_change_refusal |
| worktrees.rs preservation and cleanup | Reject busy, reopened, dirty or release checkouts. Back up ahead commits to a private wip branch with a lease before removal. Restore the newest related saved history and reject divergence. | setup_retry_preservation_and_restore |

Call `worktree` with `seed` and a row like `{"repo":"owner/repo","files":{"demo":"sample"}}`, followed by `sync` and `add`. A row may include `task_id`, `link_id`, `branch`, `path` and `setup_command`. Additional operations are `refresh`, `prepare`, `setup`, `attach`, `inspect`, `edit`, `commit`, `backup`, `remove` and `restore`. The fixtures use Git directly. No user checkout, remote service, helper or account participates.

## Subsequent evidence

[Compute recovery](compute_recovery.md) adds a start handshake, receipt retransmission after a hard exit, pending report registration and Linux parent-death handling. [Git recovery](git_recovery.md) adds merge recovery and preservation of ignored files. The gaps below describe the earlier checkpoint.

## Remaining gaps at the freeze

- Platform enforcement is unproved. The owner-only temporary directory and synthetic inputs are trusted. No attempt is made to isolate hostile code, protect against concurrent hostile filesystem changes or sweep processes after a hard machine crash. Unix process groups do not cover detached sessions. Linux cgroup memory enforcement, process-tree accounting, actual daemon probes, compose label cleanup, volume cleanup, lost ACL maps and UID borrowing from checkout_groups.rs remain untested. Windows and macOS behavior are unverified.
- Compute service retries and assignment refusal belong to the coordinator integration. Job records use a new local schema and deterministic assignment keys. The registry covers execution, excluding post-return uploads. The tests inject lease loss and cancellation, without process-level power loss or disk faults. Limits for archive entry count and expanded input are fixture-specific. The reference's arbitrary shell, Python runner_support, Close key discovery, live importers and Docker access are excluded from this experiment. No removal from production is proposed.
- Git fixtures cover fresh managed checkouts. No live credential helper, GitHub app token broker, sockets, gh shim, cross-owner trust, machine login, updater lock interaction, stale lock diagnosis, adopted clone repair, alternate object user migration, reftable repair, config transplant, ref repair or instruction symlink migration is claimed. Long-running repository polling, mirror eviction and publish retry schedules, legacy worktree records, cleanup retry scheduling, task reopening races, backup scheduling, retired default branch fallback, scratch cleanup, preservation of ignored files and mid-merge conflict classification remain gaps. Uncertain dirty worktrees are kept. The reference recovery and invalid-byte merge test families require further cases.
- Synthetic files use UTF-8 names, fixed file and log limits and file-only Git transport. The parser accepts common GitHub, SSH, HTTPS and local address forms. Exact equivalence for all URL spellings and Git implementations is unproved.

## Development evidence

The coordinator reported eight passing jobs tests and two failures in [the first test run](https://github.com/ticoteam/runner-rust/actions/runs/52284761264). The parser treated a refused host in a file URL as an SCP address. The fallback now excludes addresses containing a scheme separator. The cancellation test failed at immediate reacquisition of a resource lock. An explicit unlock on scope exit addresses lingering duplicate descriptors, a possible explanation for the intermittent failure. The unit check `an_inherited_descriptor_does_not_extend_ownership` holds such a duplicate across reacquisition to test the guard directly. See the coordinated run records for rerun results.

Started 2026-12-28 11:14:35 UTC. API settled at 11:15, implementation checkpoint at 11:21 and tests at 11:23. The lead coordinated CI. The main design change was separating durable job completion from transport acknowledgments to make lost-reply tests independent of the scheduler. Fixture limits replace ambient host probes to avoid making a worker's free space or Docker installation a condition of replay. The jobs agent also covers services, with its finish recorded there. Per-agent model time, waits, billing and token/cache breakdown are unknown. No local builds or checks by this agent.
The coordinator confirmed all six compute and side-job tests and all four worktree tests passed at `a37444a` in [run 52285792663](https://github.com/ticoteam/runner-rust/actions/runs/52285792663). The additional duplicate-descriptor regression was added later and is excluded from that count.
