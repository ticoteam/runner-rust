# Attached, closed and reserved task checkouts

The first recorded reading for this work was 2026-12-28 at 18:38 UTC. The exact start was not recorded. Implementation and tests were written by 18:46 UTC. One delegated agent handled this change. No local build, formatting, lint or test run was performed, so every row below awaits a hosted run. Agent usage and cost are unknown.

This extends [worktree release and cleanup](worktree_lifecycle.md) and [session parking](parking.md). The reference is the pinned [gittests.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs). The implementation is independent. All evidence uses disposable local repositories.

## Tests

New tests are in `tests/task_lifecycle.rs`. A pin name marks the closest reference behavior. Differences are listed under decisions.

| New test | Exact pin test | Outcome |
| --- | --- | --- |
| `attached_checkout_replays_its_first_proof_and_closing_saves_the_draft` | `an_attached_worktree_is_registered_and_certified_ready`, `an_attached_worktree_is_certified_then_saved_to_a_wip_branch_when_its_task_closes` | Not run |
| `attach_refuses_incomplete_pending_and_already_owned_checkouts` | `an_attached_worktree_is_registered_and_certified_ready` | Not run |
| `a_task_reopened_after_its_backup_keeps_the_checkout_until_it_closes_again` | `an_attached_worktree_is_certified_then_saved_to_a_wip_branch_when_its_task_closes` | Not run |
| `closing_clears_rebuildable_scratch_and_keeps_notes_and_unsaved_checkouts` | `a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay` | Not run |
| `scratch_waits_for_other_checkouts_and_outside_folders_are_left_alone` | `a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay` | Not run |
| `a_reserved_checkout_reports_each_phase_and_resumes_after_a_lost_report` | `a_worktree_reserved_for_a_waiting_task_is_checked_out_set_up_and_reported_ready` | Not run |
| `a_failed_setup_is_recorded_once_and_waits_for_an_explicit_retry` | `a_failed_setup_is_kept_until_worktree_setup_runs_it_again` | Not run |
| `a_reservation_refuses_low_space_occupied_paths_and_edits_before_setup` | `a_worktree_reserved_for_a_waiting_task_is_checked_out_set_up_and_reported_ready` | Not run |
| `only_a_whole_checkout_loses_its_stale_creation_lock` | `a_stopped_checkout_is_never_handed_to_a_turn_or_removed`, `a_whole_checkout_left_locked_initializing_is_unlocked_and_removed_when_finished` | Not run |
| `closing_unlocks_a_whole_checkout_and_respects_a_persons_lock` | `a_whole_checkout_left_locked_initializing_is_unlocked_and_removed_when_finished` | Not run |
| `a_pipe_in_place_of_the_lock_never_delays_a_session` | `a_fifo_in_place_of_a_worktrees_lock_file_never_holds_up_its_turn` | Not run |

## Behavior and decisions

* `Jobs::attach_worktree` certifies a linked worktree made elsewhere. Repeating it returns the first proof even after later commits. It refuses pending setup, missing tracked files, a checkout Git is still writing and a path held by another link. The proof records the commit as `checkout_target`, where the pin records a ref name, because the local checkout report expects a commit.
* `Jobs::close_worktree` takes a callback that says whether the task is still closed. It asks before any work, after the WIP copy and before the scratch sweep. A task reopened after the copy keeps its checkout. Its draft is by then a commit on the task branch, and the `wip/<link>` copy stays.
* The scratch sweep covers `tasks/<name>/` for checkouts stored below that folder. It waits until no other link has a checkout there and stops if any link record is unreadable. It removes recognizable caches and clean, fully published linked checkouts of the same repository. Standalone clones, symlinks, folders kept by a restore, tracked caches and anything holding a Git entry stay. A sweep failure leaves files behind and does not fail the finished removal.
* `Jobs::prepare_worktree` saves each phase locally before giving it to a caller's recorder. The local phase may be one step ahead of the recorded one, so a lost report resumes from there. An edit made before setup starts stops the reservation. A failed setup is reported as `setup_failed` and runs again only through `Jobs::worktree("setup", …)`.
* Git's own `initializing` lock is cleared only when the index exists and no index lock remains. Any other lock reason is left alone. Special files are never opened. Sessions and task closure use this check.
* These changes use JSON link records and add no SQLite reads or writes.

## Remaining gaps

* Attach now replays proof. Prepare and close still need supervisor integration. `Jobs::worktree("remove")` still refuses a stale `initializing` lock.
* If setup fails and that report is also lost, the recorded phase stays `setup_running` and the next preparation runs setup again.
* The free space check reads a supplied synthetic value. Without one, no space check happens.
* A process killed inside Git itself, outside writers racing the sweep and tasks reopened during the final `git worktree remove` are unproved.
* The hub refusal cases remain outside this change: `a_server_failure_inside_checkout_or_setup_stays_a_refusal_to_retry`, `worktree_refusals_keep_the_servers_words_and_say_what_is_missing` and `ticos_own_not_found_is_passed_on_not_taken_for_an_old_server`. So are `session_destinations_refuse_the_install_before_the_turn_writes`, `a_turns_worktree_add_checks_out_sets_up_and_then_finds_it_ready` and `a_turn_counts_only_its_own_tasks_pushes`.
