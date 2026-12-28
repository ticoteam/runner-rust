# Safety of cleanup after a task closes

Assignment 175 was in progress by 2026-12-28 18:49 UTC and the guards were written by 18:54 UTC. The exact start was not recorded. One delegated agent did the work without subagents. Nothing was built, formatted, linted or run locally. Agent usage and cost are unknown.

This hardens the closure and scratch sweep described in [task_lifecycle.md](task_lifecycle.md). The code is in [closing.rs](../src/jobs/worktrees/lifecycle/closing.rs) and [survey.rs](../src/jobs/worktrees/lifecycle/closing/survey.rs). The reference is the pinned [scratch sweep](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L2436-L2560) and its [tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs). The implementation is independent.

## Tests

All rewrite tests are in [tests/closing_safety.rs](../tests/closing_safety.rs) and use disposable local repositories. Every row awaits a hosted run. The pinned test is the closest one, and most rewrite cases go beyond it.

| Rewrite test | Exact pinned test | Outcome |
| --- | --- | --- |
| `an_edit_made_during_the_sweep_keeps_the_folder_it_is_in` | `a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay` | Not run |
| `a_sweep_stops_for_a_reopened_task_or_a_new_checkout_and_finishes_later` | None, additional | Not run |
| `a_checkout_holding_the_only_copy_of_a_commit_stays_until_it_is_published` | `a_released_tree_with_a_commit_nowhere_upstream_is_kept` | Not run |
| `repositories_and_private_files_inside_build_folders_stay` | `a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay` | Not run |
| `closing_refuses_before_saving_when_build_output_hides_private_files` | `a_finished_checkout_on_its_bots_own_computer_still_keeps_ignored_files` | Not run |
| `scratch_with_a_stale_creation_lock_goes_only_when_whole_and_old` | `a_stopped_checkout_is_never_handed_to_a_turn_or_removed`, `a_whole_checkout_left_locked_initializing_is_unlocked_and_removed_when_finished` | Not run |
| `a_task_folder_that_is_itself_a_repository_is_not_scratch` | None, additional | Not run |
| `links_go_with_their_cache_and_nothing_behind_them_does` (Unix) | `a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay` | Not run |
| `pipes_in_place_of_git_files_never_hold_up_a_closure` (Unix) | `a_fifo_in_place_of_a_worktrees_lock_file_never_holds_up_its_turn`, `locks_markers_cache_tags_and_conflict_reads_refuse_special_files` | Not run |

The last pinned name is in `worktrees.rs`. The others are in `gittests.rs`.

## Gaps found by review and closed

These come from reading the earlier code. None was reproduced by a run.

| Gap in the first version | Now |
| --- | --- |
| The task state and other links were read once, before the whole sweep | Both are read again before each deletion |
| An ignored file or commit added after the checks went with its checkout | HEAD and a mark over every entry's metadata are compared just before deletion |
| A clone, bare repository or unsaved checkout inside an ignored `build` folder went with the checkout around it | Any repository inside keeps the outer folder. Nested checkouts are considered first |
| Without its index, a half-written checkout's tracked `node_modules` looked untracked and was cleared | Caches stay in a checkout that is locked, unfinished or in the middle of a Git operation |
| Commits known only to a checkout's own log or private refs were dropped | They must be reachable from a local branch or a fetched origin branch |
| A fetched copy of a deleted remote branch counted as published | The sealed local source itself must hold HEAD, outside its `wip` branches |
| An edit hidden from status by a restored timestamp could pass | Tracked bytes are compared with the commit |
| A pipe in place of an index or ignore file could stall each Git command for up to 5 minutes | Metadata is checked before Git runs. Entries are never opened |
| `build/.env` and similar sign-in files were treated as build output | They stop the closure before anything is saved, and keep scratch in place |
| `python -m venv .` made a folder of notes rebuildable | An environment beside other files stays whole |
| Caches in a task folder that is itself a repository were cleared | That folder is not swept |

## Decisions

* **Stale creation locks.** A whole extra checkout still locked `initializing` is unlocked and removed only if the lock is at least one hour old, because no evidence shows whether its Git is still running. The task's own checkout keeps the earlier rule without an age.
* **Caches before checkouts.** The pin does the reverse. This order leaves less to inspect in each checkout.
* **Links** go with their cache and are never followed. An entry on another volume keeps its folder.
* **Keep on doubt.** An unreadable entry, a failed Git command or a pending file publication keeps the item. The finished removal still succeeds.

The pin deletes some things that stay here: caches containing a repository, socket, pipe or sign-in file, and checkouts whose log names an amended commit that no branch holds. This can leave more disk in use.

No SQLite value is read or written, so the [integer boundary rule](../AGENTS.md#sqlite-integer-boundaries) has no call site here.

## Limitations

* An ignored file written between the last look and Git's own deletion can still be lost. So can any file written into a cache at that point, or through a file handle that was already open. Closing this needs a stop on outside writers.
* The new checks cover edits made during one sweep. A later closure treats a file added to a cache as part of that cache unless it is a repository or a listed sign-in file.
* `.pem` and `.key` files do not protect a cache, because packages carry them. Tracked symlinks, submodules and files changed by checkout filters keep an extra checkout.
* The task's own checkout is not kept for commits that only its log names. Commits on its branch are saved as before.
* A pipe in another checkout's `HEAD` or `gitdir` can still delay Git commands that list every checkout.
* A kill during deletion, a second volume, letter case differences between links, publication ledgers for extra checkouts and Windows are untested. The metadata mark omits change time and file identity on Windows.
* Nothing in the running supervisor calls `Jobs::close_worktree` yet.
