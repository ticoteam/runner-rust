# Disk cleanup in a synthetic workspace

The public reference is [disk_clean.rs at c4cf6bd113](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs), with closure and scratch rules from [worktrees.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs). The independent implementation lives in `src/disk_cleanup.rs` and its submodules.

## Fixture contract

Each `DiskCleanup` owns one new temporary directory with `workspace`, `home` and `tmp` children. No option selects an existing root. The first check seeds small files once, with timestamps two days before the synthetic clock on Unix. File keys must be relative and start in one of those three directories. An example `integrations.disk` value follows.

```json
{
  "now": 1800000000,
  "total_bytes": 107374182400,
  "free_bytes": 5368709120,
  "held": [],
  "assigned": ["bot-blue"],
  "files": {
    "tmp/obsolete/output": "sample",
    "workspace/bot-blue.data/cache": "retained",
    "home/.cache/pip/download": "sample"
  }
}
```

The caller supplies free space anew with each reading. The default clock in `Snapshot::from_fixture` uses UTC epoch seconds. Assignment names include their bot or emp prefix. `held`, `keep`, `mounts`, `locked`, `tracked` and `published` use fixture-relative paths. `worktrees` accepts workspace-relative hub rows. Missing `held` suppresses temp, home, departed data and session removal. Missing `assigned` suppresses departure decisions. Fake Git confirms saved checkouts through `published`. All process, mount, assignment and Git evidence must come from synthetic data.

The acquisition threshold is 15% with a 10 GiB floor, a 40 GiB ceiling and a cap at one quarter of capacity. Emergency passes run at most every 30 minutes and aim for another 5 GiB above that mark. Daily passes below 35% aim for 35%. A separate daily timer revisits generated folders on startup, after wake or assignment loss, taking up to ten removals per pass. Its continuation runs on the next check. A mutable owner serializes passes. The report persists through empty daily and generated passes. Emergency passes always replace it.

## Evidence map

Use the trusted revision on GitHub-hosted Ubuntu 24.04 x64 with `cargo test --test disk_cleanup`. Each row names the matching test or test name prefix in `tests/disk_cleanup.rs`. All 12 checks passed in [x64 verification at 1e999dd](https://github.com/ticoteam/runner-rust/actions/runs/52299345409). The same job exercised the supervisor heartbeat with and without negotiated volume details. No local test, build, format or lint runs were performed by this contributor.

| Pinned behavior | Test target | Scope |
|---|---|---|
| Threshold caps, independent timers, retained last report | `rates_are_independent` | Deterministic seconds |
| Safe fixture creation and lifetime | `fixture_paths_cannot_escape` | Actual temporary files |
| Daily vs low cutoffs, protected prefixes, scratch source exception, caches | `daily_respects_allowlist` | Actual files and Unix timestamps |
| Open, kept, unlisted and busy folders, sibling locks, tracked and dirty caches, requested retries | `task_links_require_consensus` | Synthetic rows and provider verdicts |
| Mid-pass changes, published and bare repositories | `newly_held_reassigned` | Deterministic refresh |
| Missing observations | `unknown_process_inventory` | Fail closed |
| Runner state, mounts, sign-ins, linked worktrees, blocked ranking, volume deduplication, legacy report | `keep_mount_credentials` | Simulated holds and devices |
| Symlink containment and external sentinel | `links_into_and_out` | Unix only |
| Matching and changed package checksums, browser protection | `checksum_exceptions` | SHA-256 and synthetic Cargo metadata |
| Assignment loss, batch continuation, wake | `generated_caches_resume` | Generated project markers |
| Departed sessions, managed Git maintenance, builder gate, headroom | `maintenance_is_managed` | Recorded requests |
| Timeout, idle age, unsaved sessions | `builder_timeout` | Recorded requests |

## Limits and observations

* Removal and metadata walks are real within the disposable area. Unix byte counts use allocated blocks and omit multiply linked files. A simulated free-space balance credits those counts up to capacity. No host volume probe, process table scan, Docker daemon, Git subprocess, external update or live worktree removal is involved.
* Retry requests model the handoff to ordinary worktree cleanup. Lock sets, recorded maintenance calls, session metadata and published checkout verdicts stand in for provider integration. Saving work, real lock contention, asynchronous pass waits, per-command environment isolation and concurrent filesystem mutation remain unproved.
* The scanner conservatively retains trees containing symlinks, registrations, bare repositories or unverified checkouts. It can retain an entire mixed departed folder where the reference can remove individual clean nested checkouts. Installed-package exceptions are narrower. Wheel checksum handling, hard links, special files, oversized walks, foreign ownership, partial failures and all non-Linux environments need separate verification. The fixture makes no platform parity claim.
* The scheduler uses injected seconds for both wall time and intervals. Clock discontinuities and host suspend detection require integration evidence. Coverage of the supervisor wire path is separate from this module's readiness assertions.

## Contribution record

One delegated contributor examined the pinned contracts and wrote this module, fixtures and evidence map. The first recorded UTC checkpoint was 2026-12-28 12:49:12 after initial source reading. Implementation and tests were handed off around 12:54 UTC. The exact start, finish, first compile, token categories, cached usage, cost and CI waits are unknown for this contribution. The observed checkpoint interval was approximately five minutes. It excludes initial reading, documentation and CI. The main implementation difficulty was separating the reference's provider checks from disposable filesystem behavior while preserving the order of pressure relief. The explicit refresh hook makes late holds and reassignment testable without sleeps or live accounts.
