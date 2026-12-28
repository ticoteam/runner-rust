# Host fields in synthetic heartbeats

The pinned contracts are [session_sizes.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/session_sizes.rs), [device_id.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/device_id.rs) and [runner.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L961-L976). The rewrite lives in `src/host_readiness.rs`.

## Decisions

The supervisor owns a single scan and a completed report. A full heartbeat collects any completed result without waiting. It schedules a blocking worker on first use and when at least 30 minutes have passed since the previous start, provided no scan remains active. Until a scan succeeds, the heartbeat omits `readiness.session_worktrees`. A later failure preserves the previous UTC timestamp and counts.

On Unix, the worker inspects only the private store's `jobs/workspace/sessions` subtree. Each real directory immediately inside a valid `bot-<id>` folder counts as a worktree. IDs are 1 to 100 ASCII characters, start with a letter or digit and may also contain underscores, periods and hyphens. The worker totals allocated 512-byte blocks on the sessions volume, including directory and symlink metadata within a tree. It skips symlink targets and counts a multiply linked file once per bot. Missing folders count as empty. The largest 200 bots by bytes qualify, with bot ID breaking ties. JSON object order carries no meaning.

Only `integrations.synthetic_device` supplies identity. For example, use this synthetic fixture inside a temporary runner configuration.

```json
{
  "integrations": {
    "synthetic_device": {
      "machine_id": "30313233-3435-3637-3839-616263646566"
    }
  }
}
```

The optional `ioreg` string holds simulated command output with a quoted `IOPlatformUUID` assignment. A string `machine_id` takes precedence. The first lookup caches the result for the supervisor lifetime, including absence. The top-level `device_id` is the lowercase SHA-256 digest of the versioned Tico salt including its trailing zero byte and the UUID's 16 bytes. Absent, malformed, nil and all-ones UUIDs yield no field. Docker fixtures and Docker heartbeats suppress it. There is no host ID detection, command execution or identity persistence.

## Evidence

One contributor worked on this slice. The first recorded UTC checkpoint was 2026-12-28 13:23:18 during contract review. Source and test drafts were present at 13:25:41 UTC. Exact start, compile and execution timings, usage and cost are unknown here. No local build or test was run. Run the following targets on trusted GitHub-hosted Ubuntu 24.04 x64 CI. All eight cases [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52305323257).

| Target | Test name or prefix | Behavior |
| --- | --- | --- |
| `cargo test --test host_readiness` | `synthetic_identity` | Known UUID byte sequence, salt, per-owner stability and distinct IDs |
| Same | `only_the_quoted` | Synthetic platform UUID matches compact machine ID, serial ignored |
| Same | `no_host_fallback` | Missing, misplaced, invalid, placeholder, serial-only and Docker inputs |
| Same | `allocated_space` | Actual allocated blocks, links within and across trees and bots, stray files, symlink boundaries |
| Same | `counts_only` | Empty bots, slug syntax and length limits |
| Same | `missing_sessions` | Empty report for absent roots and linked workspace |
| `cargo test --lib host_readiness` | `largest_two_hundred` | Selection at the cap with tied sizes |
| Same | `pending_and_failed` | Injected permission failure, no overlap, retained report and exact refresh deadline |

The tests use temporary directories and synthetic input. They do not establish behavior during concurrent path replacement, real permission changes, volume mounts, shutdown with a running blocking worker or high-volume scans. Non-Unix builds omit session sizes. The supervisor can pick up a completed measurement only on a subsequent heartbeat. Live identity detection and enrollment are outside the experiment.
