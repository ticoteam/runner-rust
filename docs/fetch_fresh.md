# Fetch freshness in disposable Git fixtures

The comparison uses the [pinned fetch behavior](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/fetch_fresh.rs), [turn caller](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs), [chat and shared rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs) and [push notice](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/events.rs).

The runner distinguishes a generation check from the refresh on an identified turn. The latter runs even on a previously placed checkout. An attempt can reuse its own successful fetch for less than 15 seconds. The checkout still evaluates local changes and integrates the tracked tip. A human chat can start from a fetch begun less than 300 seconds ago. A new placement, engine restart, shared checkout, task, memory pass or automated message requires a foreground fetch unless the same attempt already fetched. A personal chat can use the refreshed base for its private copy.

The engine keeps history in memory by the identity of the sealed Git directory. The fixture supports one upstream per base. Foreground turns fetch main directly from the sealed file source into `refs/remotes/origin/main`. The maintenance mirror retains its separate sync schedule. Eligible chats use a background fetch with a 45-second Git timeout into `refs/tico/fetched/origin/main`. A later chat advances the tracking ref only after checking ancestry and its previous value. A diverging tip forces a foreground fetch. A failed prefetch clears chat freshness. Local commits in a shared checkout can be rebased on a clean tree. A conflict triggers an abort and a warning.

The supervisor advertises `push_hints_v1`. A `pushed` notice invalidates matching known, unshared placements before scheduling their local prefetch. Only names already bound by a turn can select a repository. A push during a successful fetch requires a further fetch. The fixture holds the repository lock through background writes, so another turn may briefly wait. Maintenance contention leaves the checkout stale.

## Regression inventory

All five cases are in `src/jobs/worktrees/turn/freshness/tests.rs` so the tests can inspect the private engine cache without a public test interface. Outcomes await central GitHub-hosted verification.

| Case | Observable |
| --- | --- |
| `reuse_expires_from_fetch_start_and_only_for_eligible_turns` | Simulated exact expiry boundaries, new placement, task, personal, memory pass and shared selection |
| `same_attempt_applies_its_fetch_after_dirty_files_are_cleared` | Safe retry integrates the previous tip, and a new task turn gets the next revision |
| `recent_chat_stages_only_the_private_ref_and_next_chat_promotes_it` | Working tree, tracking ref and FETCH_HEAD stay unchanged during prefetch. The next chat sees the update. Unknown bot, duplicate hint and generation change included |
| `failed_prefetch_and_rewritten_history_force_a_foreground_fetch` | Missing local source, conflicting branch rewrite, private ref retirement and preservation of diverged history |
| `shared_turn_rebases_clean_changes_and_aborts_conflicts` | Untracked file protection, replay of an independent commit, conflict rollback and clean index |

## Limits

The [checkout group gate](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/checkout_groups.rs) requires isolation and an available pool of leased OS users. The pinned turn caller gates granted paths for the primary and fallback launches. This experiment has only a single unprivileged fixture user. Its checkout and personal-copy path selection remains in force, with no change to supplementary groups, owners or ACLs. The enabled path, sticky directory protection, durable group allocation, lost-map recovery, failed permission changes and revocation before UID reuse remain unsupported and untested. Fixture locks cannot isolate mutually hostile processes.

Explicit computer worktrees retain their registered branch and target. They do not represent the separate task-session worktrees tracking the bot upstream in the pin. Cross-worktree sharing, multiple upstream branches, sibling reads, push completion timestamps, pushes before the first known placement, the stream-to-supervisor delivery interval, concurrent hint races, hard cancellation during rebase and non-Unix replacement detection still need evidence. Shared trees conservatively keep ignored files. A rewind to an ancestor can remain behind an already newer tracking ref until a foreground fetch. There is no external Git transport, remote credential lookup or installation access.

## Work record

One delegated contributor, zero nested agents. Exact start unknown. At 2026-12-28 13:54:55 UTC the source comparison was in progress. At 13:56:14 UTC the independent fixture transport was written. At 13:59:08 UTC the turn integration and five cases were ready for central verification. No local compile, formatting, lint or test run. First compile, first working turn, retries, model time, waits, uncached input, cache reads and writes, output and cost for this slice are unknown.
