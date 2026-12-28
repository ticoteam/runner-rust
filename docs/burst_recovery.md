# Burst checkout recovery

Assignment 184 covers three guards for a borrowed Burst checkout: when a turn may start on it, when its work counts as published, and what a restart reports about it. One delegated contributor worked from 2026-12-28 19:13 UTC. The code and tests were written by 19:17 UTC. Nothing was compiled, formatted, linted or run during this work. All hosted results are pending.

The [checkout module](../src/jobs/burst.rs) and [recovery module](../src/jobs/burst/recovery.rs) hold the implementation. The [tests](../tests/burst_recovery.rs) use disposable local repositories, a loopback hub and synthetic rows.

**These guards are not yet connected to the runner.** The tests call them directly. See [integration](#integration).

## Tests

| New test | Pinned test |
| --- | --- |
| `publication_needs_a_clean_checkout_and_an_answer_from_the_source` | `burst_checkout_requires_a_clean_tree_published_to_base` |
| `a_turn_starts_only_when_the_checkout_has_nothing_unpublished` | `burst_turns_start_only_on_a_checkout_with_nothing_unpushed` |
| `restart_checks_a_started_turns_checkout_before_sending_its_result` | `burst_restart_checks_the_checkout_before_recovering_its_record` |

The three pinned tests are in [execute/tests.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L6555-L6655). The pin has no `burst.rs`. Its logic is in `execute.rs`, `readiness.rs`, `runner.rs` and `state.rs`.

Three more tests have no pinned test of their own:

- `restart_accepts_a_commit_that_reached_the_source_another_way`: a stale tracking ref does not cause a false report.
- `restart_keeps_a_saved_result_and_ignores_ordinary_turns`: only an interrupted Burst turn without its own result is marked, and a repeated check keeps the mark.
- `publication_refuses_another_branch_and_diverged_history`: a missing upstream or diverged source refuses publication and leaves both sides unchanged.

The two existing unit tests in `burst.rs` are unchanged.

## Behavior

- **Start.** The repository seals must match, bot instructions must exist, the tree must be clean, and a non-backup origin ref must contain HEAD. This check reads local refs only, as the pin does.
- **Publication.** HEAD must be on a branch that follows the default branch. The check fetches `main` from the sealed source and requires it to contain HEAD. A cached ref is not enough. An unavailable source, a failed command or a busy repository counts as unpublished.
- **Push.** Only a live turn may push. The source accepts a fast-forward and nothing else.
- **Restart.** A turn that had started gets `burst_checkout: "unpublished"` on its interrupted result if the publication check fails. Recovery never pushes, because the restart lost the turn's redactor and its commits may hold secrets. A turn that was only claimed is not checked.

Recovery saves its finding in the pending marker before any upload, so a second crash reports the same thing. The pin saves it in SQLite in the same transaction as the interrupted completion.

The recovery query reads text columns only. The tests read `ack` as `i64` and convert it with `usize::try_from` before comparing it with the number of events.

## Integration

These changes are in files outside this assignment:

1. `shared::claim` must add `burst_repository` to the payload it saves. It currently keeps only the ID, bot and lane, so recovery would find no Burst turns.
2. `Engine::recover_startup` must call `Jobs::recover_burst` after `shared::restore` and before it uploads pending results.
3. A Burst turn must check `Repository::burst_state` after placement. On failure it must not start, must report `burst_checkout: "mismatch"` with an interrupted outcome, and must request a heartbeat.
4. After an acknowledged start, a Burst turn must call `Repository::publish_burst(true)` before it settles. It must first screen its commits for secrets. On failure it reports `burst_checkout: "unpublished"` with an interrupted outcome.

Steps 3 and 4 must use the `Repository` methods. A placed turn already holds the repository lock, so the `Jobs` wrappers would find it busy and report a failure.

## Limits

- The start and finish paths of a real Burst turn, including the `mismatch` report, are untested until the integration is done.
- The restart test writes the rows and marker a dead runner would leave. It does not kill a process.
- When the source has moved ahead, the pin tries to rebase and push again. This version refuses and keeps the commit for review.
- The local `running` phase is saved just before the start request. A crash in between causes one extra check.
- Imported legacy snapshots build their own interrupted result and do not get this check.
- Sealed local fixtures replace GitHub access and token requests. Credentials and network failures are not covered.
- First compile, first working turn, model time, token use and cost are unknown.
