# Branches moved by another checkout

Assignment 178. The code was started by 2026-12-28 19:02 UTC and the code and tests were written by 19:04 UTC. The exact start of reading was not recorded. One delegated agent did the work without subagents. Nothing was built, formatted, linted or run locally. Agent usage and cost are unknown.

A second checkout can take a task branch and rebase it. The first checkout's HEAD then names the new commit while its index and files still hold the old one. Git shows that as staged changes, and committing them would undo the new main. The reference handles this in [`catch_up_moved_branch`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L2261-L2314). The independent version is in [moved.rs](../src/jobs/repositories/refresh/moved.rs).

**Status: not connected.** No production path calls `follow_moved_branch` yet, so it has no effect and will raise a dead-code warning, which the lint job treats as an error. The [wiring](#required-wiring) is outside this assignment's files.

## Tests

No test has run. Integration tests are in [tests/branch_movement.rs](../tests/branch_movement.rs) and unit tests are in [moved/tests.rs](../src/jobs/repositories/refresh/moved/tests.rs). All pinned names are in [gittests.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs).

| Rewrite test | Exact pinned test | Kind | Needs wiring | Outcome |
| --- | --- | --- | --- | --- |
| `checkout_follows_its_branch_after_a_rebase_elsewhere` | `a_branch_rebased_from_another_worktree_catches_the_builders_files_up_to_it` | Integration | Yes | Not run |
| `real_edit_keeps_a_moved_checkout_exactly_as_it_is` | `a_moved_branch_with_a_real_edit_in_the_builders_tree_is_left_as_it_is` | Integration | Only to exercise the new code | Not run |
| `staged_revert_by_the_builder_is_not_a_moved_branch` | `a_bots_own_staged_revert_is_not_a_moved_branch` | Integration | Only to exercise the new code | Not run |
| `release_frees_the_old_copy_of_a_commit_merged_after_a_rebase` | `a_released_tree_on_the_pre_rebase_copy_of_a_merged_commit_is_freed` | Integration | No | Not run |
| `release_keeps_a_later_commit_the_rebased_branch_lacks` | `a_released_tree_with_a_commit_nowhere_upstream_is_kept` | Integration | No | Not run |
| `commit_after_a_move_does_not_undo_the_new_main` | None, additional | Integration | Yes | Not run |
| `cleanup_after_a_move_saves_the_branch_without_a_snapshot` | None, additional | Integration | Yes | Not run |
| `late_edit_to_a_file_the_move_replaces_stops_the_whole_switch` | None, additional | Unit | No | Not run |
| `late_edit_to_any_other_file_survives_the_switch` | None, additional | Unit | No | Not run |
| `edit_hidden_by_an_index_flag_is_found` | None, additional | Unit | No | Not run |
| `ignored_file_in_the_way_is_never_overwritten` | None, additional | Unit | No | Not run |
| `staged_return_to_the_old_commit_after_following_is_kept` | None, additional | Unit | No | Not run |
| `unfinished_operation_or_index_lock_defers_the_switch` | None, additional | Unit | No | Not run |

## When a checkout follows

All of these must hold. Otherwise nothing changes and the caller continues with the checkout as it is.

1. HEAD is on the registered branch, and no Git operation or index lock is present.
2. The newest entry in this checkout's own HEAD log differs from HEAD. Commands run elsewhere do not write that log.
3. The branch's log contains that older commit.
4. The index is exactly the older commit's tree, and Git reports no unstaged edit.
5. Every file the switch replaces or deletes still has its committed contents on disk. Every path it adds is vacant.

HEAD is read again, then a two-tree `read-tree -m -u` moves the index and files. Git refuses the switch before writing if a file it would replace was edited after the checks. An edit to any other file stays as an unstaged change.

## Differences from the pin

These come from reading the pinned code and Git's documented behavior. None was reproduced by a run.

* **Arrival is logged.** The pin leaves the HEAD log on the old commit. If the bot later stages a return to exactly that commit, the next pass would take it for the same move and discard it. Here `update-ref` adds an entry to the HEAD log after the switch, on condition that the branch is still at the followed commit.
* **Ignored files are protected.** Since Git 2.34, `read-tree -u` may overwrite an ignored file. The pin relies on it to refuse untracked files only.
* **Hidden edits are found.** Contents are compared with the old commit, so `--assume-unchanged` cannot hide an edit to a replaced file.
* **Open operations wait.** The pin does not check for a merge, revert or rebase in progress.

The checkout follows any move that passes the checks, including a rewind, as the pin does. The old commit stays in both logs until they expire or are removed.

## Required wiring

The checkout must catch up before anything reads its status, commits, saves a snapshot or starts a turn. Add this to `impl Tree` in `src/jobs/worktrees.rs`:

```rust
/// Catch up with a branch that another checkout moved. See moved.rs.
async fn follow_branch(&self) -> Result<()> {
    if self.known
        && self.marker.checkout_state == "ready"
        && let Ok(admin) = self.registration()
    {
        self.repo
            .follow_moved_branch(&self.dir, &admin, &self.marker.branch)
            .await?;
    }
    Ok(())
}
```

Then call it in three places:

| Place | Position | Call |
| --- | --- | --- |
| `Jobs::operate` in `worktrees.rs` | Just before `match operation` that starts with `"add" \| "prepare" \| "restore"` | `if !matches!(operation, "remove" \| "restore") { tree.follow_branch().await?; }` |
| `Tree::remove_with` in `worktrees.rs` | After the `kept unfinished checkout` check, before `let head = self.verify().await?` | `self.follow_branch().await?;` |
| `Checkouts::place` in `worktrees/turn.rs` | After `tree.verify()` for a registered task worktree | `tree.follow_branch().await?;` |

The second call also covers `Jobs::close_worktree`. The third has no test here. Each place already holds the link and path locks.

## Limitations

* The runner's locks do not stop outside Git commands or editors. An ignored file created in the way between the vacancy check and the switch can still be overwritten. Git should refuse if the file is untracked but not ignored.
* If the branch moves again between the switch and its log entry, the operation fails. Later passes then see an index that matches neither commit and leave it for a person.
* If the process stops between those two steps, the files are already correct but the arrival is not logged. The staged-return case above is then unprotected.
* A missing or expired HEAD or branch log means the move cannot be proved, so the checkout stays stale.
* Submodule changes, a file replacing a folder or the reverse, and names that are not plain UTF-8 are left alone. A rename that changes only letter case is also left alone on filesystems that ignore case.
* A refused move is silent. The pin's `worktree_caught_up` record is not written, because the event schema belongs to another file. Git timings are still recorded.
* Partial writes from a full disk, Git versions, Windows and symlinked files are untested.

No SQLite value is read or written, so the [integer boundary rule](../AGENTS.md#sqlite-integer-boundaries) has no call site here.
