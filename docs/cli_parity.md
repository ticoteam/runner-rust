# Task worktree commands and diagnostic retries

This extends the [operator command map](commands.md). The reference is the pinned [worktree CLI](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees/cli.rs), [operator dispatch](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/main.rs) and [client](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/client.rs). The Rust experiment uses its existing local Git job engine for checkouts, registration records and locks. The new command code only handles the synthetic turn, loopback protocol and operator output.

## Fixture

Use an explicit synthetic configuration in a fresh temporary directory. The hub must be an unprivileged loopback HTTP listener. These properties go inside `integrations`.

```json
{
  "repo": "owner/demo",
  "repositories": {"owner/demo": {"example": "first"}},
  "worktree": {
    "bot": "worker",
    "task_id": "f0000000-0000-0000-0000-000000000001",
    "branch": "task/demo"
  }
}
```

With `worktree` present, the bot label identifies a synthetic turn. The current task applies unless the command supplies `--task`. Explicit UUIDs are normalized and short task names are resolved with the fixture hub. The hub must list a single matching writable repository. Add registers the task link, then uses the fixture files for the initial local source commit. Later adds reuse the source. Setup finds the task's unfinished link first. Attach uses the fixture repository and branch as hints and checks the linked checkout through the job engine. Paths are shown relative to the fixture workspace.

Omitting `worktree` retains offline fixture operations with explicit `--task`. The previous fallback to a shared task named `task` could put unrelated calls in one checkout. The pinned command refuses calls without a task. The offline test covers this refusal and verifies that existing edits survive a second add.

Parsed worktree commands emit a single JSON line. Exit 0 reports the local link and verified state. Exit 1 reports an error. The projection of a hub refusal includes code, status, retryability and selected operation, limit and wait fields. The CLI suppresses free-form hub detail and unrelated fields. Invalid command syntax still uses the parser's standard exit 2.

## Binary evidence

The coordinator can run `cargo test --locked --test cli_parity` in the trusted GitHub-hosted workflow. Every test launches the compiled binary with an empty environment except the temporary directory setting. Each uses a separate disposable directory and an ephemeral loopback listener. All five [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294).

| Test in `tests/cli_parity.rs` | Contract exercised | Result at handoff |
| --- | --- | --- |
| `diagnostics_retry_transient_inventory_without_starting_a_runner` | Status and doctor retry a transient assignment failure once and leave the fixture directory unchanged | Passed |
| `offline_registration_is_repeatable_and_attach_checks_the_branch` | Missing task refusal, source reuse, retained edits, mismatched branch refusal and valid attach without a hub request | Passed |
| `worktree_grants_and_refusals_precede_local_state` | Path rejection, read-only grant, projected worktree limit and rejection of incomplete proof before creating state | Passed |
| `registered_setup_retries_explicitly_and_reuses_the_checkout` | Task lookup, stable POST key after a 502, failed setup, explicit retry from serialized link detail, UUID normalization, verified reuse and missing checkout refusal | Passed |
| `registered_attach_checks_existing_local_proof_before_reporting_ready` | Attach an existing linked checkout after removing the fixture registration, verify the branch and publish the local proof | Passed |

## Remaining gaps

* The command never reads ambient bot credentials or discovers existing workspaces. It omits machine Git fallback, credential sockets, live provider operations, disk floor probes and arbitrary setup programs. Setup accepts only empty, `true` and `false` fixtures. The turn label does not authenticate a bot.
* The job engine retains local intermediate phases. The CLI publishes ready or failed setup proof. Intermediate remote transitions, atomicity across local Git and hub writes, concurrent CLI races, legacy links, retired machine recovery and warnings remain incomplete. The experiment refuses unverified remote states and requires a local registration for resumption.
* The CLI uses validated identifier segments. Arbitrary escaped task selectors, exact error text, complete server payload forwarding, and machine-specific paths are outside this fixture. Attach takes a repository and branch hint from configuration. Discovering them from an external checkout is unsupported.
* The retry budgets are one retry for operator requests and three for worktrees. Waits double from one second without jitter. POST retries reuse their key. PATCH retries send the same proof. Retry exhaustion, adoption under partial failure, lost final PATCH responses and platform differences need more evidence. These changes do not alter event upload timing.
* Status still returns the original assignment and eligibility payloads. Doctor checks simulated readiness. See [existing diagnostic limits](commands.md) for unverified login, installation and platform behavior. No production removal is proposed.

## Work record

One CLI agent started at 12:56:01 UTC on 2026-12-28. Implementation and five binary tests were handed to the coordinator by 13:01:32 UTC. Documentation finished at 13:02:07 UTC. This overlaps other work. Build, test, formatting and lint execution belong to the coordinated hosted workflow. No local builds, checks, suites or benchmarks ran for this work. Agent model time, cache reads, cache writes, uncached input, output tokens and cost are unknown.
