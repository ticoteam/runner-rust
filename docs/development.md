# Development log

All times UTC on 2026-12-28 unless stated. The reference is [Tico c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327). The original runner is measured separately by the comparison coordinator. No other rewrite was used.

| Time | Observation and decision | Evidence or follow-up |
| --- | --- | --- |
| 11:13:52 | Started active goal tracking. Split provider state machines, streaming delivery, and jobs plus repositories across three GPT-6.3 Astra High agents. The lead owns integration and verification. | First source reads at 11:13:56. Unknown per-agent cache and billing data. |
| 11:15 | [Original preflight](https://github.com/ticoteam/runner-rust/actions/runs/52283037283) queued without a worker. Repo runner list empty, organization list inaccessible. | Cancelled after the user switched the project to standard hosted workers. Continued source work throughout. No measured idle loss. |
| 11:17 | [Hosted preflight](https://github.com/ticoteam/runner-rust/actions/runs/52283672531) passed. Branch received revised instructions at e6a54c0. | ubuntu-24.04 x64, 4 cores, 16,366,488 kB RAM, 85G free, AVX2. Push workflow accepts the named maintainer on the assigned branch, pins checkout and reference, and grants read-only contents. |
| 11:18:53 | [First debug compile](https://github.com/ticoteam/runner-rust/actions/runs/52283878394) at dbd5b5f took 22.67 s. Ownership moves into a keeper and a generation ticket fences late cleanup. The updater has a separate observation generation. | Two tests exercised seven handoff and three drain schedules. EveryState 0.4.14 accepted ten traces, detected six individual broken invariants and refused the stale update at line six. The interrupted-running invariant also held in the old model as expected. Clippy passed. The handoff harness uses pipe readers and injected phases. Provider-level interrupt timing needs separate evidence. |
| 11:21 | [Second checkpoint](https://github.com/ticoteam/runner-rust/actions/runs/52284421424) at 27976e8. Chose an append-only journal with an in-flight range recorded before HTTP, a bounded queue and an independent per-attempt lock. The SSE reader retains only complete cursors. | Dependency resolution was offline. Replaced the initial YAML dependency with yaml-rust2 so quoted and unquoted scalars can follow the legacy YAML rules. CI reads the pinned current and retained wire fixtures and harness TOML, without installing any CLI. |
| 11:21:44 | Goal meter showed 386,877 tokens and 472 seconds. | Snapshot of the goal counter. Inclusion of all agent usage, cache reads, cache writes, uncached input, output, model time, cost and cumulative agent hours unknown. |

## Open work

Connect the child-process driver to claims, renewals, completion recovery, session fences, side services and development-only integrations. Verify each provider and normalized replay. Freeze the functional baseline before the independently measured retry change. Track skipped checks and unverified behavior separately from passing evidence.
