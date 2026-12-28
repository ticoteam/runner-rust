# Session size reporting and prompt recovery

## Worktree storage

The pinned [session_sizes.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/session_sizes.rs) measures allocated disk space. Its [heartbeat caller](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L961-L966) schedules a scan on a full heartbeat and includes the last complete report when available. The rewrite already does this in [HostReadiness](../src/host_readiness.rs) through [the supervisor](../src/supervisor.rs). A failed scan leaves the previous counts and timestamp intact. The [inventory tests and earlier hosted result](host_readiness.md) cover all five reference test topics, including a simulated read error. Real permission changes and concurrent path replacement remain unverified. There is no separate lightweight heartbeat path in this supervisor.

## Oversized prompts

The recovery signal comes from the claim. Disk usage never selects a transcript for compaction. The pinned [initial provider](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L714-L728) can compact a saved thread. A [later fallback on a task](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L1433-L1480) starts fresh when the conversation carries `compact_first`. The signal cannot identify which thread overflowed.

[Plan::open](../src/continuity.rs) previously restored the saved fallback unconditionally. The new decision retains its workspace key and reserves the same binding, skips the saved transcript and cursor, and supplies a checkpoint and visible history. Acceptance commits the replacement. Losing the lease preserves the original thread. An exact source continuation still requires its recorded thread. A task model selected as the initial provider remains eligible for the normal compact-first sequence.

The pinned [fallback window rule](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/fallback.rs#L49-L60) lets only the named fallback use its own `compact_at`. [Provider selection](../src/providers/routing.rs) now uses the turn's window for default routes, a substituted gateway model, and a missing or null override.

## Evidence

The [new synthetic cases](../tests/session_sizes.rs) target `cargo test --test session_sizes` on trusted GitHub-hosted Ubuntu 24.04 x64. All four await hosted verification.

| Test | Observable decision |
| --- | --- |
| `oversized_task_restarts_the_fallback_and_keeps_the_primary` | Primary resumes. Fresh fallback receives the checkpoint and only visible history. A later turn resumes the accepted replacement. |
| `a_lost_replacement_keeps_the_side_workspace_and_thread` | A rejected proposal leaves the original workspace key and transcript available. |
| `compact_first_preserves_an_exact_source_continuation` | A saved job routes back to the same provider and requires the exact thread. |
| `only_the_named_model_can_override_the_turn_window` | Named override, null override, default with the same model and gateway substitution. |

These tests exercise routing and persistence with temporary SQLite state. They do not drive a complete limit and retry through a fake provider, measure provider compaction, or exercise nonboolean recovery flags. Short-prompt eligibility retains the rewrite's conservative context check for side sessions. The reference can reuse side notes without that check. Full replay equivalence remains open.

One additional agent recorded contract review at 2026-12-28 13:54:25 UTC and the source and test drafts by 13:56:22 UTC. No nested agents, local builds or local test runs. Exact start, model time, waits, cache reads and writes, uncached input, output and cost are unknown. Hosted execution and retries belong to the coordinated run log.
