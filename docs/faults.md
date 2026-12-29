# Panic reports in the development runner

The comparison uses [the pinned hook and queue](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/panics.rs), [startup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/main.rs#L616), [maintenance](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L769) and [worker cleanup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1845).

The CLI installs a process hook only for `run` after opening a synthetic configuration. Library supervisors leave their host's hook alone. One recorder belongs to the disposable CLI process and keeps only relative Rust module names and line numbers. A dependency, absolute path or invalid name maps to the same anonymous location with line zero. Missing locations are ignored. The hook drops arrivals during contention and can still read a poisoned lock. Pending data stays in memory.

Each maintenance pass drains at most five locations in arrival order before fetching desired state. It posts the development release and locations to `POST /api/v2/runners/errors` on the configured loopback hub. An empty batch makes no request. Refusal consumes a batch. The first accepted occurrence starts an hour of suppression, including after drain or refusal. Overflow drops a new occurrence without starting its timer.

## Evidence to run on a trusted hosted revision

| Pinned observation | Rewrite check |
| --- | --- |
| One report per location per hour, burst capped at five | [Unit tests](../src/faults.rs) exercise the exact hour boundary, overflow, order, repeated drains, contention, independent recorders and anonymous locations. |
| The report precedes the rest of a maintenance pass | [CLI test](../tests/faults.rs) runs an isolated child with backtraces enabled. Two identical caught panics yield one location and silent stdout and stderr. A simulated 404 still permits heartbeat and claim. Disabling the fixture suppresses the request. |

The CLI test enables both `synthetic` and `panic_before_maintenance` in `integrations.faults`. Only a fixed, caught panic runs in this fixture, and only with unwinding enabled. The test uses a temporary directory and an ephemeral loopback server. The test covers a surviving process. A fatal process exit before maintenance loses in-memory notices. Recovery of a saved attempt after worker failure requires separate evidence.

For privacy the CLI suppresses the previous hook's raw output and filters join errors. The pinned CLI chains its previous hook. The rewrite accepts only ordinary ASCII module components, so unusual filenames and backslash-separated paths lose location detail. There is no external reporting service, live opt-in check or durable report retry. Hub-side handling, poison recovery and platform-specific source paths remain unverified.

## UTC record

On 2026-12-28 at 14:00 UTC the reference review identified the maintenance ordering and worker cleanup requirements. At 14:02 UTC the recorder, CLI wiring and synthetic checks were drafted. One delegated contributor covered these files. Exact start, model time, token breakdown and cost are unknown. No local builds or tests ran. Hosted results and integration timing belong to the coordinating run.

At [5b95f9b](https://github.com/ticoteam/runner-rust/actions/runs/52311167053) the recorder and CLI checks passed along with `worker_panic_recovers_ordered_output_and_frees_the_lane`. The binary reported one sanitized site after the staged status event, posted one interrupted result and accepted a second claim on the same lane. A separate Clippy error in an idle fixture was corrected in [9ccdef4](https://github.com/ticoteam/runner-rust/actions/runs/52312134902). Panics outside the turn execution future and shutdown during recovery need separate coverage.
