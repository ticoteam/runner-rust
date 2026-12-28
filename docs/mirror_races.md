# Mirror relocation races and failed base clones

Assignment 166 compares [repositories.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/repositories.rs) and [gittests.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. It closes two gaps listed in [mirror refresh](mirror_refresh.md): the untested worktree race and the missing retry of a base clone. The code is in `src/jobs/repositories.rs` and `src/jobs/repositories/mirror.rs`. `refresh.rs` needed no change because it reads the sealed source directly.

## Decisions

- **Late users of a mirror.** Other Git processes do not know about the repository lock. After the source query and replacement clone, the runner asks Git again whether the mirror is unreadable. It then checks object users, the seal, worktrees, locks, refs and configuration bytes. Nothing awaits between these checks and the rename.
- **Check after the move.** The moved copy is checked once more before the replacement is installed. If a worktree, lock, ref or repair slipped in, the original goes back to its usual path.
- **Failed base clone or fetch.** If the mirror became unreadable after its own refresh, it is rebuilt under the same rules and the base is tried once more. `sync` reports the kept copy in `preserved_mirror`. An earlier `.broken-` copy still prevents another rebuild.
- **A readable mirror stays.** If it cannot be cloned, the error says it needs attention and suggests `git fsck`. If an existing base cannot fetch from it, the original error is kept, because the base's own refs or locks can be the cause. The pin asks for attention in both cases.
- **No half clones.** A base is cloned beside its final path and renamed when complete. An exclusive rename protects even an empty folder created during cloning. The seal uses the configuration measured before publication. A clone whose seal cannot be saved is retained under `metadata` with an `unsealed-` prefix unless a registered worktree requires the original path. The failed request reports the saved name. The pin instead clones in place, records `partial` and later deletes a recognized half clone.
- **Timeouts and file errors** never start a rebuild. They say nothing about the mirror.

## Tests

The public tests are in `tests/mirror_races.rs`. They put a FIFO in place of the source's `HEAD`, so the source query waits while the test changes the mirror. This needs no network, SSH helper or production hook. The private tests are in `src/jobs/repositories/mirror/tests.rs` and cover states between two steps that the public API cannot pause at.

None has been compiled or run at handoff. Results await coordinated hosted verification.

| Rewrite test | Exact pinned test | Scope |
| --- | --- | --- |
| `relocation_refuses_a_worktree_added_during_the_source_query` | `mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query` | Checks the refusal, unchanged configuration, worktree revision and draft. The pin calls the private move on a readable mirror. This test starts from a damaged one that is repaired during the query. |
| `relocation_refuses_a_late_worktree_even_if_the_mirror_is_damaged_again` | `mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query` | Supplement. Only the repeated worktree check can refuse this case. |
| `a_worktree_registered_just_before_the_move_puts_the_mirror_back` (private) | `mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query` | Supplement for the check after the move. Uses a synthetic registration. |
| `relocation_refuses_an_object_user_added_during_the_source_query` | `mirror_rebuild_refuses_a_repository_using_its_objects` | Supplement. The pin tests only a user that existed before the query. |
| `relocation_refuses_refs_and_locks_changed_during_the_source_query` | `mirror_rebuild_refuses_unpublished_refs_and_different_remote_shas` | Supplement for a late packed ref. The late lock has no pinned test. |
| `a_quiet_source_query_still_allows_the_rebuild` | `only_a_git_unreadable_default_format_mirror_is_preserved_before_rebuild` | Control. Shows that the FIFO itself does not cause the refusals. |
| `a_failed_base_clone_rebuilds_the_mirror_once` (private) | None | The pin implements this retry in `update_inner` without a dedicated test. |
| `a_failed_base_fetch_rebuilds_the_mirror_and_keeps_local_edits` (private) | None | Same retry for an existing base. |
| `a_base_fetch_blocked_by_its_own_lock_does_not_blame_the_mirror` (private) | None | Covers the deliberate difference above. |
| `a_readable_mirror_that_cannot_be_cloned_stays_and_leaves_no_half_clone` | `fetching_a_bots_repository_clones_it_and_leaves_no_half_clone` | Partial. Shares only the empty parent folder and later retry. The pinned test covers a different clone function. |
| `a_base_clone_that_cannot_be_sealed_is_withdrawn_and_can_be_retried` | `fetching_a_bots_repository_clones_it_and_leaves_no_half_clone` | Partial, for the same reason. |
| `an_empty_directory_reserved_during_the_clone_is_not_replaced` (private) | None | Verifies that publication refuses an empty target too. |
| `a_checkout_created_during_the_base_clone_is_not_replaced` (private) | None | Compares the pin's handling of a folder that already exists. |
| `an_unmanaged_folder_at_the_base_path_is_left_as_it_is` | `fetching_a_bots_repository_clones_it_and_leaves_no_half_clone` | Partial. Covers only the refusal to replace an occupied folder. |

## Limitations

- An outside process can still act between the check after the move and the second rename, or keep an open handle to the moved copy. Its work survives in the `.broken-` copy, but links to the usual path then reach the new mirror.
- The two renames are not atomic. Between them the mirror path is briefly absent, including when the original is put back. A crash there leaves the original under its `.broken-` name.
- A crash after a clone is renamed and before its seal is saved leaves an unmanaged repository that needs a person. The withdrawal handles errors only. Crash and power-loss injection were not tested.
- A second failure after a successful rebuild returns an error with both causes. It has no test. The same applies to a clone that is kept because a worktree is already registered in it.
- `a_half_clone_the_bot_user_made_is_still_tico_s_and_one_by_anyone_else_is_not` has no counterpart. This fixture never clones in place and has no separate bot user.
- A catch-up reports a mirror that needs attention, but does not return the name of a copy kept by a rebuild. `sync`, `refresh_mirror` and successful explicit repairs can report it.
- Object users are now searched twice during a rebuild. The cost for a large state directory is unmeasured.
- The FIFO tests require Unix. The pin's credentials, HTTPS transport, disk check, saved status rows and retry delays remain outside this change.

## Work record

One delegated contributor with no nested agents. The exact start is unknown. The comparison was in progress at 18:29 UTC on 2026-12-28, and this record was written at 18:32 UTC. There were no local builds, tests, lint or formatting. No SQLite values are read or written here. First successful compile, retries, model time, waits, cached and uncached input, output tokens and cost are unknown for this slice.
