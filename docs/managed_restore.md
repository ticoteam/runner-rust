# Managed restore and release of task checkouts

Assignment 185. The first clock reading was 2026-12-28 19:23:08 UTC. The code and first tests were written by 19:27:17 UTC, with corrections and this page after that. One delegated agent did the work, with no nested agents. The first implementation was included in the [green development run at 605bffd](https://github.com/ticoteam/runner-rust/actions/runs/52378503701). The moved checkout changes below still await verification.

A heartbeat reply can ask the runner to `restore` a reopened task's checkout or to `remove` one with `release` set while its task is still open. The supervisor ignored both. It now handles them in [checkouts.rs](../src/supervisor/checkouts.rs), [restored.rs](../src/supervisor/checkouts/restored.rs) and [released.rs](../src/supervisor/checkouts/released.rs). The reference is [worktrees.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. This builds on [restoring over leftover files](restore_checkout.md), [worktree release](worktree_lifecycle.md) and [task closure](task_lifecycle.md).

## Behavior

**Restore.** The files come back through `Jobs::worktree("restore", …)`. The runner then sends one report with `state` `pending`, `checkout_state` `checkout_ready`, `setup_pending` true, `cleanup` false, the checkout proof and, if a folder was moved aside, `restore_source`. The hub answers with `prepare`, which reports `ready`. A hub that refuses the proof fields by name with a 422 gets the older report without them.

**Release.** The checkout goes only if it is clean and its commits are published. The report is the same as for any removal. Unpublished commits, unsaved files and merges stay as they are. The release commits nothing and does not sweep the files beside the checkout.

**Turns.** A release waits for any turn on the task or its subtasks. A restore also waits for its bot's main lane.

**Links.** Each action reads the current link first and does nothing in these cases:

- The link is missing, listed twice or carries an invalid destination. A moved checkout accepts only a removal without `release`.
- The action carries a task, repository, path, branch or owner that differs from the link. This check now applies to `prepare` and ordinary removal too.
- For a restore, the task is closed, its bot is archived, deletion was requested, or the link is present or already has checkout progress.
- For a release, `release_requested` is not set on the link.

The link is read again after the release's inspection and before its removal. It is also read again after a restore and before its report. If it then describes a different checkout, the proof is not sent.

## Tests

Tests are in [tests/managed_restore.rs](../tests/managed_restore.rs) and run the supervisor against a loopback hub with disposable Git repositories. Those marked unit are in [checkouts/tests.rs](../src/supervisor/checkouts/tests.rs) and call the action handler directly. The pinned tests are in `gittests.rs` unless another file is named. They call the restore or removal function directly, so the hub traffic here is additional coverage.

| Rewrite test | Pinned test |
| --- | --- |
| `a_reopened_task_reports_its_restored_checkout_and_prepare_finishes_it` | `a_reopened_task_gets_its_checkout_back_and_keeps_a_leftover_folders_files_beside_it` |
| `a_refused_restore_report_is_sent_again_without_moving_the_checkout` | `a_restore_retried_after_its_checkout_was_made_keeps_it_and_still_names_the_kept_folder` |
| `a_restore_defers_even_a_failing_setup_until_prepare` | None |
| `an_older_hub_hears_of_a_restore_without_checkout_records` | None |
| `stale_or_ambiguous_links_restore_nothing` | None |
| `a_link_changed_during_a_restore_never_gets_the_old_proof` | None |
| `a_release_keeps_unpublished_work_and_frees_the_checkout_once_pushed` | `a_released_tree_with_a_commit_nowhere_upstream_is_kept` |
| `a_release_never_aborts_a_merge` | `a_release_tree_mid_merge_is_kept_and_never_aborted` (`worktrees.rs`) |
| `a_release_needs_a_request_that_still_stands` | None |
| `a_release_waits_for_turns_on_its_task_and_not_for_a_chat` (unit) | `a_turn_on_the_removed_task_or_on_a_subtask_of_it_holds_its_removal` and `a_closed_trees_removal_is_not_held_by_another_turn_of_its_bot` (`worktrees.rs`, both for closed tasks) |
| `a_restore_waits_for_its_bots_chat_as_well` (unit) | None |

`a_released_tree_on_the_pre_rebase_copy_of_a_merged_commit_is_freed` is matched below the supervisor by `published_patch_after_a_rebase_allows_release` in `tests/worktree_lifecycle.rs`.

## Decisions that differ from the pin

- The synthetic fixture supplies available space in bytes.

- **A task closed during a restore still gets its report.** The hub then knows there are files to remove.
- **A release whose task has since closed is an ordinary closure.** It saves unpublished work to the `wip/` branch, where the pin applies the release rules and refuses.
- **Late restores are skipped.** The pin leaves that check to the hub.

## Driver

Restore now stops at `checkout_ready` until the hub requests preparation. Release checks for a current request again under lock before removal and leaves task scratch alone. The withdrawal test changes the response on the final read as well as during discovery.

## Limitations

- A refused action is only logged as deferred. The pin also reports the reason to the hub and waits 5 minutes to 6 hours between tries. Here the hub's own schedule decides.
- The 5 GiB guard applies to supplied free space only. The runner does not measure the volume.
- The managed move path requires a nonempty destination identifier in `left_behind`. The reference also recognizes other truthy values. The older standalone Boolean fixture still exercises WIP preservation alone.
- Actions run one at a time inside the heartbeat, so a slow restore or setup delays the next one. The pin runs them in the background.
- Crashes are simulated by a refused report or a failed setup. No process is killed.
- No SQLite value is read or written, so the [integer rule](../AGENTS.md#sqlite-integer-boundaries) has no call site here.

First compile, hosted waits, model time, token usage and cost are unknown.

## A bot moves while the task stays open

The [reference tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L5671-L5995) use a destination string inside `detail_json`. Earlier tests of the standalone removal set a Boolean and closed the task. That missed both the supervisor decision and the distinction between the published topic and a draft.

The supervisor now holds the same task locks and checks the current link before saving, after the WIP copy and again before removal. A different destination or generation stops the operation. The old checkout registration records the pre-snapshot commit before any index or working copy commit. A later retry can offer only that committed prefix to the task branch. A legacy history containing a known snapshot title skips that offer. A refused fast-forward leaves the old branch alone. Removal requires a confirmed WIP copy even when the topic push succeeds. The moved path skips scratch cleanup.

A move requires an explicitly open link to advance a topic. A closed task, an archived bot, a delete request, or finished pull requests suppress that publication. A change in eligibility while saving defers removal for a fresh action. The [reference checks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L3076-L3083) also restrict publication to unpushed work. The synthetic source uses main as its default branch, so commits already on main need no topic push.

These eight [loopback cases](../tests/managed_restore.rs) await verification.

| Check | Expected evidence |
| --- | --- |
| `finished_moves_keep_commits_in_wip_and_never_advance_topic` | Current task status, action flags and archival each prevent a fast-forward even when it would succeed |
| `finishing_the_task_during_a_move_withdraws_the_topic_push` | Closing during the WIP save keeps the checkout until a new removal request, with the topic unchanged throughout |
| `a_moved_bot_publishes_its_commits_and_keeps_drafts_only_in_wip` | Exact topic tip, untouched main, one WIP child containing the loose file |
| `a_changed_destination_keeps_the_checkout_and_never_promotes_a_snapshot` | An interrupted removal keeps the staged and working versions in separate commits. Retrying publishes only the original tip |
| `a_moved_bot_preserves_a_refused_amendment_without_overwriting_topic` | A conflicting amendment survives at its exact hash in WIP |
| `a_moved_bot_keeps_every_draft_when_the_wip_destination_is_occupied` | A conflicting WIP blocks removal. Ignored, tracked and loose bytes remain in place |
| `a_moved_checkout_refuses_stale_actions_before_saving` | Changed destinations, mismatched paths or tasks and a stale release leave local and source refs alone |
| `a_queued_link_recovers_the_draft_in_an_independent_workspace` | A second root receives three refs and the queued link. The working file travels, the ignored log stays behind and setup reports the saved head |

This uses sealed local fixture repositories. There is no atomic transaction across Git refs and hub state. A destination change immediately after a check can still race the operation. The save can leave local preservation commits after refusal. The registration keeps its original publication boundary through later edits, so subsequent work may be available only in WIP. The two roots model one shared source by transferring Git refs between disposable peers. With an amended commit that diverges from the published branch, the recovery selector can retain the branch and report a skipped WIP. That amendment then requires manual retrieval from the saved ref.
