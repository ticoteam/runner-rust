# Tico runner in Rust

This repository contains a development-only Rust implementation of the [pinned Tico runner contracts](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs). It exercises the runner against a disposable hub, test repositories and synthetic provider processes. **Functional parity remains under review.** See [coverage and omissions](docs/coverage.md) before interpreting any comparison.

Do not install, enroll, deploy or point this program at an existing Tico directory. It requires a configuration in a private temporary directory with `synthetic` set to true and an HTTP loopback address with an explicit unprivileged port. It launches its own fake providers. A synthetic update request ends at the test hub.

The [CLI checks](docs/cli_parity.md) cover registration and diagnostics. The turn fixtures exercise [resident voice sessions](docs/voice_turns.md), [metering](docs/meter.md), [parked children](docs/kept_sessions.md) and [simulated updates](docs/follow.md).

See the [heartbeat capability ledger](docs/capabilities.md) for offer order, rollback and managed behavior. The [late-edit checks](docs/late_checkout.md) distinguish a disposable linked Git checkout from [simulated disk cleanup](docs/disk_cleanup.md).

The [c10612f review](docs/candidate.md) includes [five complete build pairs](docs/results/ci-checkpoint-c10612f-1.md), [managed workload measurements](docs/workload-c10612f.md) and a [reference inventory](docs/results/reference-c10612f.md). Later work on [publication and checkout waits](docs/checkout_turn.md) and [command settlement and compaction](docs/codex_park.md) is separate. [036f49c](https://github.com/ticoteam/runner-rust/actions/runs/52406607949) passed 1,521 Linux x64 debug tests, models and lint. It has no repeated optimized or platform results.

The [first review series](docs/review-series.md) has five synthetic workload rounds and [four complete build pairs](docs/results/ci-checkpoint-71b658e-1.md). It failed optimized package cleanup and one restored test pass. The [verification record](docs/development.md#first-review-disposition) tracks the investigation. Recent investigations cover [managed Pi receipt loss](docs/tool_retry.md), [task push attribution](docs/task_pushes.md) and [the release profile trial](docs/results/release-pair.md). See the [development log](docs/development.md) for verification status by revision.

## Follow a turn

1. [The supervisor](src/supervisor.rs) advertises readiness, listens for events, negotiates server capabilities, and retries an unanswered claim with its original key and body. The [admission controller](src/admission.rs) separates reserved work from local execution capacity.
2. [The turn driver](src/turn.rs) renews the lease and manages the child process. [Continuity](docs/continuity.md) isolates conversations, login changes, clear operations and fallback threads. [Provider adapters](docs/providers.md) implement Codex, Claude Code, Antigravity ACP and Pi. [Additional frame tests](docs/frames.md) cover ACP negotiation and Pi queue handling.
3. [Delivery](docs/delivery.md) journals ordered events before upload, preserves the transmitted range across retries and waits for acknowledgments before completion. [Pressure tests](docs/pressure.md) cover partial receipts, blocked producers and malformed replies. [Shared state](docs/shared.md) documents the marked SQLite fixture adapter. The [pinned read-only observer](docs/reader.md) checks active claims in the new database. [Side-job compatibility](docs/side_compat.md) covers import cursors and pending Close transcripts.
4. [Drain decisions](src/drain.rs) distinguish queued work, resumable turns and unsafe continuations. [Keeper and update traces](docs/proof_fidelity.md) exercise ownership transfer and update races against two EveryState models.

The runner also includes [operator commands](docs/commands.md), [accounts and holds](docs/accounts.md), [compute, repositories and worktrees](docs/jobs.md), [instructions, watchers and skills](docs/services.md) and [optional integrations](docs/integrations.md). The linked guides describe which effects are simulated and which assertions remain open.

Since the measurement freeze, [lane admission](docs/placement.md), [harness management](docs/harnesses.md), [watcher children](docs/watchers.md), [compute replay](docs/compute_recovery.md), [meeting imports](docs/side_service.md) and [browser actions](docs/browser.md) have additional synthetic tests. [Local diagnostics](docs/flight.md) and [opt-in load reports](docs/perf.md) use independent feature switches.

[Wire checks](docs/wire_audit.md) exercise a provider exchange against two contract versions. See [synthetic checkout placement](docs/checkout_turn.md), [subscription updates](docs/subscription_lifecycle.md), [prompt continuity](docs/prompt_parity.md) and [temporary disk cleanup](docs/disk_cleanup.md) for the integration tests.

## Reproduce the evidence

Use the [compute instructions](AGENTS.md) and [comparison protocol](COMPARISON.md). The owner reconfirmed standard GitHub-hosted runners for these three public rewrites on 2026-12-28 at 21:13 UTC. The workflows accept trusted maintainer pushes to the assigned branch. A fork or pull request cannot dispatch them. Keep builds, tests and measurements off the development machine and inspect hooks before pushing.

- [Verify](.github/workflows/verify.yml) builds the locked workspace, runs the synthetic suite, publishes the test inventory, checks ten schedules and negative controls with EveryState, and runs Clippy. The [runner fixture](tests/runner.rs) creates its own hub and exercises the real executable.
- [Platform checks](.github/workflows/platform.yml) repeat the suite on macOS and Linux ARM when the platform marker changes.
- [CI timing](docs/measurement.md) explains the five cold and warm build pairs. [Streaming](.github/workflows/workload.yml) measures elapsed, accelerated and simulated loads separately. Only the benchmark exposes the fixed pacer.

See the [build measurements](docs/ci.md), [frozen runtime results](docs/runtime.md), [later process measurements](docs/runtime_iteration.md), [negotiation cohort](docs/runtime_negotiation.md), [paired Python and native Pi memory measurements](docs/barrier.md) and [maintenance experiment](docs/retry.md). The measurement freeze precedes changes to [account persistence](docs/account_state.md), [record retention](docs/retention.md) and [Git recovery](docs/git_recovery.md).

Check the [engineering log](docs/development.md) for revisions, outcomes, timing and known limitations. The [assertion crosswalk](docs/crosswalk.md) explains how to read the generated inventory. Counts of linked declarations are evidence of overlap. They cannot establish equivalence.

[License](LICENSE) · [Notices](NOTICE)
