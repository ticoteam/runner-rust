# Backup copy safety

The review for assignment 154 was under way by 17:55 UTC on 2026-12-28. The code and tests were written by 17:59 UTC, and this page followed at 18:00 UTC. One delegated agent did the work without local builds, formatting, lint or test runs. Hosted verification is pending, so no case below is claimed as passing.

This compares the backup section of the pinned [gittests.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L4259-L5048) with the independent [copy implementation](../src/jobs/worktrees/backup.rs). It replaces the locked explicit backup described in [Git recovery](git_recovery.md) and [worktree reporting](worktree_report.md).

## Test map

All rewrite tests are in [tests/backup_parity.rs](../tests/backup_parity.rs). Pin names are the exact function names in `runner-rs/src/gittests.rs`.

| Rewrite test | Pin test | Difference in the fixture |
| --- | --- | --- |
| `commits_are_copied_once_and_again_after_five_minutes` | `an_unpushed_commit_is_copied_to_its_wip_branch_and_copied_again_only_once_it_moves` | Runs actual passes and ages the saved attempt. |
| `a_refused_copy_gives_a_reason_and_waits_an_hour_across_a_restart` | `a_copy_that_cannot_be_pushed_says_why_keeps_the_checkout_and_is_retried_after_an_hour` | A held ref lock refuses the push. The pin points origin at a missing repository. |
| `a_copy_replaces_only_its_own_previous_history` | `a_copy_never_replaces_other_work_on_its_wip_branch` | Also amends a commit after its copy. |
| `redirected_origins_receive_no_copy` | `a_copy_goes_only_to_the_checkouts_own_repository` | Five redirections, each with the old seal and again resealed. |
| `a_fetched_copy_does_not_count_as_publication` | `a_copy_is_not_published_work` | Does not set the copy as the branch's upstream. The seal refuses that configuration edit. |
| `a_stalled_copy_leaves_inspection_and_removal_available` | `a_stalled_remote_holds_up_neither_the_checkouts_git_nor_its_removal` | The work is on main, which ordinary removal requires here. |
| `passes_and_reports_continue_beside_one_stalled_copy` | `a_stalled_copy_holds_back_neither_the_next_pass_nor_its_reports` | Also checks a second owner and stopping a copy. |
| `one_stalled_repository_does_not_delay_another` | `a_stalled_copy_holds_back_no_other_checkouts_copy` | None beyond local transport. |
| `a_queued_copy_lands_after_stalled_ones_reach_their_deadline` | `a_healthy_copy_behind_more_stalled_ones_than_slots_still_lands_within_minutes` | Also retries one timed out copy after five minutes. |
| `a_copy_remains_after_publication_and_checkout_removal` | `a_wip_copy_survives_removal_even_once_the_default_branch_holds_its_work` | None beyond local transport. |
| `a_new_disk_restores_the_copy_ahead_of_the_task_branch` | `a_checkout_rebuilt_on_a_fresh_disk_starts_from_its_wip_copy_not_the_older_task_branch` | Moves only the source and its seal to new state. |
| `publication_retires_an_earlier_copy_failure` | No dedicated pin test | Covers the pinned `copy_due` rule for published work. |

Two unit tests in `backup.rs`, `refusals_wait_an_hour_and_other_attempts_five_minutes` and `reasons_omit_causes_and_stay_short`, check exact delay boundaries and the reported text. They have no separate pin tests.

## Decisions

* A pass reads local Git state to choose due work, starts each copy as a task and returns. At most eight copies run at once. Each has 60 seconds after it gets a slot. A timeout or dropping the owner kills Git's process group.
* A copy holds only its own link's copy lock. It does not hold the repository, link or checkout locks, so inspection, removal and a turn can proceed. The push runs from the base clone because the checkout may be removed meanwhile.
* The explicit `backup` operation uses the same path and ignores the retry delay. It finishes with an ordinary inspection. If a turn owns the link, that inspection returns busy although the copy was saved.
* Success and timeouts wait five minutes. Other failures wait one hour. An atomic record in `copies/<link>.json` keeps the last copied commit, attempt time and reason across restarts. The pin uses a file in the worktree's Git folder.
* A clock set backwards makes a copy due. An unreadable record is treated as absent because it must not block the checkout.
* Before a push, the source and base seals must match, both origin addresses must be the managed mirror, and no `url` rewrite may exist. The push names the sealed source by path.
* The push has a lease. A background or explicit copy may replace its own last copy after a rewrite. Cleanup may only move the branch forward. Other history is kept.
* The stalled repository is a FIFO in place of the source's wip ref. Git blocks opening or reading it. The test detects that wait without a listener, URL or network connection.
* This change reads no SQLite values. The integer conversion rule does not apply.

## Limits

* The supervisor now schedules a background pass after each successful maintenance cycle outside drain. A separate task owns all copy handles. The heartbeat overlays the latest result with `Jobs::report_copies`. `a_managed_pass_copies_the_unpublished_head_and_advertises_it` checks that report and the actual destination ref on a temporary repository.
* The local Git helper discards stderr, so a refused push says only that the push failed. The pin adds Git's first line.
* A missing source blocks later inspection because every ordinary operation checks its seal. The pin still inspects that checkout.
* Cleanup that must copy to a stalled source fails within the deadline, holding the repository lock until then. Restore, sync and release read the source under that lock without this deadline.
* Tests rewrite saved times rather than wait. They do not cover token requests, HTTP stalls, credentials, machine sign-in, Windows or a configuration change between the destination check and the push.

No timing results are claimed. Token use, model time and cost for this assignment are unknown.
