# Restoring a checkout over leftover files

Assignment 173 started on 2026-12-28 by 18:45 UTC. One delegated agent wrote the change, with no subagents. Nothing was built, formatted, linted or run locally, so every row below is unverified until the coordinator's hosted run. Agent usage and cost are unknown.

This extends [Git recovery](git_recovery.md) and the [naming and lookup of kept folders](kept_names.md). The reference is the pinned [restore action](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L3355-L3463) and its [tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L5051-L5419). The implementation is in [restore.rs](../src/jobs/worktrees/restore.rs).

## Behavior

An explicit `restore` of a known task checkout first looks at what is at its path.

| At the path | Result |
| --- | --- |
| Nothing | The existing restore steps run |
| This task's registered checkout | Verified and kept |
| A plain folder, or one whose `.git` leads nowhere | Moved whole to `.left-behind/<name>-<UTC time>`, then the checkout is written |
| A symlink, a file, another Git checkout, or a folder with a checkout nested inside | Refused and left in place |

A successful restore names the newest kept folder in `restore_source`. The name comes from disk, so a retry reports it even if the earlier attempt failed after the move. `kept_folders` lists every folder in the order it was moved.

## Decisions

* **Read the `.git` entry instead of asking Git.** A failing Git command can also mean a refused owner or a damaged repository. A folder counts as a leftover only when `.git` is absent, is a pointer to a missing location, is text that is not a pointer, or is a directory without `HEAD`. The reference moves any folder that Git cannot read, so this is stricter.
* **Refuse before moving where possible.** The saved commit, requested revision, nested checkouts, stale registration and destination are checked first.
* **Cover the phases around a failure.** In `initializing`, files written between attempts get their own kept folder. The move is refused if Git still registers an unfinished checkout. In `ready` or `removing`, a checkout that lost its `.git` file is kept whole and written again, unless its registered index holds staged edits.
* **Move ordinary dependency folders.** Symlinks inside a leftover move without being followed. The inspection limit is 200,000 entries, up from 10,000. Live checkout removal keeps its stricter limit and symlink refusal.

## Tests

The new cases are in [tests/restore_checkout.rs](../tests/restore_checkout.rs) unless marked as unit cases in [restore/tests.rs](../src/jobs/worktrees/restore/tests.rs). All fixtures are synthetic and disposable.

| New test | Pinned test in `gittests.rs` |
| --- | --- |
| `reopening_moves_a_plain_folder_aside_whole_and_names_it` | `a_reopened_task_gets_its_checkout_back_and_keeps_a_leftover_folders_files_beside_it` |
| `a_dead_git_pointer_and_an_unsaved_edit_are_kept_byte_for_byte` | `a_leftover_folder_with_a_broken_git_file_and_an_edit_is_kept_unchanged_while_the_checkout_comes_back` |
| `a_blocked_move_leaves_every_file_in_place` | `a_restore_that_cannot_move_the_leftover_folder_aside_moves_and_deletes_nothing` |
| `a_link_or_a_file_at_the_path_stays_as_it_is` (Unix) | `a_restore_path_that_is_a_symlink_or_a_file_is_left_as_it_is` |
| `an_unrelated_working_repository_is_never_moved` | `a_restore_path_holding_a_working_git_checkout_is_never_moved` |
| `repeating_a_finished_restore_keeps_the_checkout_and_the_same_note` | `a_restore_retried_after_its_checkout_was_made_keeps_it_and_still_names_the_kept_folder` |
| `a_retry_after_a_failed_checkout_still_names_the_moved_folder` | `a_restore_that_failed_after_the_move_names_the_kept_folder_when_a_later_try_succeeds` |
| `low_disk_cleanup_of_a_finished_task_skips_kept_folders` | `finished_task_cleanup_leaves_folders_a_restore_kept_untouched` |
| `files_written_between_attempts_get_their_own_kept_folder` | None, additional |
| `a_checkout_that_lost_its_git_file_is_kept_and_written_again` | None, additional |
| `staged_edits_of_a_broken_checkout_block_the_move` | None, additional |
| `a_checkout_inside_the_leftover_blocks_the_move` | None, additional |
| `only_a_git_entry_that_leads_nowhere_counts_as_a_leftover` (unit) | None, additional |
| `nested_checkouts_and_oversized_folders_are_refused` (unit) | None, additional |

The unrelated repository is initialized in place, where the pinned test clones one. The cleanup case runs the low-disk pass, because this runner has no separate sweep after each checkout removal. The pinned case calls that sweep directly.

## Hooks

* `Jobs::worktree("restore", row)` is the only entry point. It needs no new row fields, and callers read `restore_source` from the answer.
* `Tree::add` calls `Tree::clear_restore_path(input)` before its phase checks, for `restore` only. In the `queued` and `removed` phases it then uses `restore::holds_checkout` and `Tree::move_aside`.
* No SQLite value is read or written here, so the [integer boundary rule](../AGENTS.md#sqlite-integer-boundaries) has no call site in this change.

## Limitations

* A restore killed after Git wrote the files but before it dropped its creation lock is accepted once clean, but stays locked, so later removal refuses it. `Tree::finish_creation` in the separate lifecycle work completes that step. To use it, add `else if op == "restore" { self.finish_creation().await?; }` after the `if fresh` block in `Tree::add` once both changes are in.
* If another checkout advances the task branch between a failed attempt and its retry, the retry writes the checkout and then refuses because its reserved commit moved.
* `inspect` still reports an error while a leftover occupies the path of a removed checkout.
* A folder with a nested checkout or an unreadable subfolder is refused, where the reference moves it. A bare repository without a `.git` entry is treated as a plain folder and moved whole.
* Writers outside the runner's locks, a kill during the rename itself, moves across mounted filesystems and Windows behavior are not tested.
