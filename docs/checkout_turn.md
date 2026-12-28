# Checkout placement in synthetic turns

The comparison target is [placement.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/placement.rs), its caller in [execute/turn.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs) and the checkout ownership rules in [sessions.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs).

## Fixture contract

The synthetic runner accepts a seeded local repository such as `config.repo = "acme/demo"`. The runner uses its own temporary jobs workspace. It can initialize the base from the fixture source if needed. Each engine remembers the last generation, checkout identity and warning for each bot. A changed generation or replacement checkout triggers a refresh. An unavailable source leaves an existing base usable and permits another attempt in the same generation. A warning is available through the engine and goes to the turn's diagnostic stream. A subsequent successful refresh clears it.

An explicit `worktree` object selects an existing registration by repository, task, link, branch and workspace-relative path. The fixture uses the same fields as the jobs API. The runner rechecks setup state, branch and both directions of the Git registration before allowing use. A mismatch returns an interrupted completion with an explanation without launching a provider or attempting a fallback. Link and path locks protect a task checkout during a turn. A main checkout holds the repository lock. A later revision retries a contended lock with backoff. A wait longer than 1.5 seconds gives back the local slot and reports a wait on a managed grant. Once preparation finishes, the turn must reacquire before launch.

The selected directory becomes the fake process's working directory. Its private home and temporary directory stay separate. The continuity binding includes a digest of checkout identity, including device and inode on Unix. The synthetic Codex probe reports only fixed labels for two known directory suffixes. The same placement stays in scope across fallback choices. A claim without a repository or worktree uses the existing private session directory.

## Evidence

| Reference behavior or boundary | Regression | Original regression result |
| --- | --- | --- |
| Returning bot, one refresh per generation, unrelated untracked file, diverged history, tracked changes, unavailable source retry, warning lifetime and repository lock | `generation_refresh_keeps_changes_and_retries_only_unreachable_sources` in the worktree module | Passed at [22178f9](https://github.com/ticoteam/runner-rust/actions/runs/52298830677) |
| Protection from removal, mismatched task and changed branch | `worktree_holds_registration_and_checks_branch_on_every_turn` in the worktree module | Passed at [22178f9](https://github.com/ticoteam/runner-rust/actions/runs/52298830677) |
| Real fake-provider cwd, new and warm sessions, preservation of dirty files, repeated diagnostics, bad path with fallback configured, missing source without a base | `provider_uses_selected_directory_and_rejects_a_bad_registration_before_launch` in `tests/checkout_turn.rs` | Passed at [22178f9](https://github.com/ticoteam/runner-rust/actions/runs/52298830677) |

The local fixture supports a sealed main branch and file-only Git transport. It skips detached or other branch heads. Automatic per-task session creation, plural attachment resolution, checkout-specific timeout schedules, external remotes, instruction-link repair, shared fetch freshness, bot ownership changes, push and publication of histories, and isolation under separate OS users remain outside this slice. Warning text names the synthetic source and excludes file names. The added contention case holds a real exclusive lock until a wait notification and requires a new reservation. Successful fallback cwd, lock fairness across processes, ignored-file collisions, interrupted Git updates and non-Unix directory replacement remain unproved.

## Work record

One delegated contributor worked from 2026-12-28 12:38:47 UTC to 12:44:15 UTC. No additional agents were started. The completion path was adjusted during integration to avoid a start request without a provider thread. Compilation, formatting, tests and measurements are coordinated centrally. No local validation was run. First compile, first successful turn, hosted retries, model time, waits, cache reads, cache writes, uncached input, output tokens and cost are unknown for this slice.
