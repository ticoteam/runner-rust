# Mirror refresh, damaged mirrors and old Git locks

Assignment 146 compares [repositories.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/repositories.rs) and [gitlocks.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gitlocks.rs) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. The code is in `src/jobs/repositories/mirror.rs`. All examples use a disposable jobs directory and file-only Git with synthetic identities.

## Contract

`Jobs::refresh_mirror` updates only the private mirror. It waits up to one second for the repository lock, then returns a busy error that still carries its `TryLockError`. Each repository has its own lock. Compute checkouts use the same wait.

The configuration seal comes first. A changed or malformed mirror configuration is reported and left in place. A person repairs it, and the next refresh proceeds. A symlink or special file anywhere in the mirror is refused.

A Git lock matters only if the seal check or fetch fails. The error names the oldest lock below the state root. At 30 minutes it also gives the age and asks a person to check that no Git is running before removing it. The runner never moves or removes a lock.

A mirror is rebuilt only when all of these hold:

- Its seal matches, its `refs` directory is missing and Git exits with 128. This is the only damage recognized as safe to rebuild.
- It has no registered worktrees or Git locks, and no repository under the state root borrows its objects.
- Every packed ref has the same value in the source. A detached HEAD must be a source tip.
- No earlier `.broken-` copy awaits review.
- A complete new clone has a byte-identical configuration, so the existing seal still applies.

The seal, worktrees, locks, readability and refs are checked again before the move. The original survives under a unique `.broken-` name. `sync` and `refresh_mirror` return that name in `preserved_mirror`. A failed second rename puts the original back.

If the source cannot be read, a sealed mirror with a readable main commit is returned as `cached` with its age. A mirror that needs attention is always an error. When the source is readable but the mirror cannot take its refs, the mirror stays in place with a suggested `git fsck`. In a base catch-up this becomes a warning, and the base is left as it was.

## Evidence requested

All cases are in `tests/mirror_refresh.rs`. None has been compiled or run at handoff. Results await coordinated hosted verification.

| Pinned test | Independent case and scope |
| --- | --- |
| `repository_syncs_do_not_block_other_refreshes_and_same_repository_wait_is_bounded` | `one_busy_repository_has_a_bounded_wait_and_does_not_block_another` holds one lock, refreshes another repository, checks the busy error with different letter case, then releases the lock during a wait. |
| `malformed_mirrors_and_old_ref_locks_are_reported_without_replacement` | `malformed_configuration_and_old_locks_are_reported_without_replacement` covers old configuration and ref locks, a recent ref lock, unchanged contents and recovery after manual repair. |
| `only_a_git_unreadable_default_format_mirror_is_preserved_before_rebuild` | `an_unreadable_published_mirror_is_preserved_before_one_rebuild` checks the kept files, unchanged seal, new tip and refusal of a second rebuild. |
| `mirror_rebuild_refuses_registered_worktrees` | `rebuild_refuses_registered_worktrees` keeps an unpublished draft. |
| `mirror_rebuild_refuses_a_repository_using_its_objects` | `rebuild_refuses_absolute_and_relative_object_users` checks both alternate forms. |
| `mirror_rebuild_refuses_unpublished_refs_and_different_remote_shas` | `rebuild_refuses_unpublished_refs_and_a_different_source_tip` checks both refusals and the unchanged packed refs. |
| No single pinned test. Compares the cached result of `refresh_mirror`. | `source_loss_uses_the_cache_but_rewritten_history_needs_attention` covers a missing source, a damaged mirror without a source and a source rewrite. |

## Differences and remaining gaps

- `mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query` has no matching test. The final checks are intended to cover it, but file-only transport gives no point to inject the race. An outside writer can still act between the last check and the rename.
- The two renames are not one atomic step. A crash between them leaves the mirror absent and the original under its `.broken-` name. The next sync then creates and seals a new mirror. Crash and power-loss injection were not tested.
- The pin force-updates and prunes only the default branch. This fixture fetches all branches without force or pruning, as before. A rewritten source branch therefore needs attention. A branch deleted from the source later blocks a rebuild.
- An ordinary fetch can leave an older value in `packed-refs`. If the loose refs are then lost, the rebuild is refused. The pin compares the same two sources.
- The pin rebuilds a mirror once when cloning a base from it fails. That retry is not implemented. Such a mirror is usually still readable, so the pin's own checks would normally refuse the rebuild.
- Mirror inspection walks the whole mirror before each fetch. Its cost on a large repository is unmeasured.
- The pin's low-disk check, repository polling, retry delays, saved status rows, 30-day removal, GitHub tokens and HTTP configuration overrides are outside this change. The base configuration repair and instruction backup tests in the pinned file are also outside it.
- `Jobs::worktree` still fails immediately on a held lock until its caller adopts the bounded wait.

## Work record

One delegated contributor with no nested agents. The exact start is unknown. The comparison was in progress at 17:36 UTC on 2026-12-28. Handoff was around 17:38 UTC. There were no local builds, tests, lint or formatting. No SQLite values are read or written here. The coordinator owns hosted verification and result links. First successful compile, retries, model time, waits, cached and uncached input, output tokens and cost are unknown for this slice.
