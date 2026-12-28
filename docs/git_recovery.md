# Synthetic Git recovery after the freeze

See [backup safety](backup_parity.md) for the later changes to locking, periodic copies and heartbeat reporting. Those changes supersede the earlier copy behavior below.

This supplement updates the repository and worktree gaps in [jobs.md](jobs.md). It compares [worktrees.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs) and [repositories.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/repositories.rs) with the private temporary fixtures. All Git processes use synthetic identities and file-only transport. The tests use an ordinary Git source repository, a bare mirror, a base and a linked checkout.

## Behavior and cases

| Reference behavior | Fixture decision | Case in tests/git_recovery.rs |
| --- | --- | --- |
| Backup lease, lost reply, interrupted checkout and removal | Repeating an already published head repairs the marker. A durable removing phase precedes Git removal. Restoration can fetch a saved branch when the local task branch is gone. A partial checkout must be clean and match its recorded start or target. | resume_after_push_and_after_removal_with_no_duplicate_commits |
| Saved history and conflicting writers | Read the current task and backup refs directly from the synthetic source. Select a tip containing the task branch, source branch, saved ref and recorded backup. Refuse independent tips until a merge contains them all. Cleanup never rewinds a saved ref. | independent_history_blocks_cleanup_until_a_merge_contains_both_tips |
| Dirty cleanup and recheck for task reopening | Only an explicit task_closed true permits snapshotting. Screen names and staged and working file contents. Save the index first, then remaining edits on the local task branch. Copy the resulting tip to the private wip ref. A simulated still_closed false keeps the checkout after the copy. | staged_and_unstaged_versions_survive_reopening_and_restore |
| Ignored output and local preservation | Keep non-build ignored files in place unless left_behind is true, also accepted inside detail. In that case move them under a unique workspace-relative .left-behind slot. Report kept_folders in the marker. Restore moves a plain intervening folder aside but refuses nested Git checkouts. | ignored_notes_and_intervening_folders_stay_local_and_separate |
| Unfinished merge | Inspection reports merge_in_progress and unmerged_paths. Match Git's reproduced stages, verify all other index paths and require exact original AUTO_MERGE bytes. A release, edited conflict, CRLF-only edit or invalid text keeps the merge. | only_untouched_conflicts_are_aborted |
| Partial resolution | A resolved bracketed filename among remaining conflicts changes the stage set even when the resolution selects our side. | resolving_one_path_to_ours_keeps_the_entire_merge |
| Adoption and base refresh | Explicit adopt accepts an unsealed fixture base only if its configuration matches a fresh clone of the same private mirror. It records adoption durably. A changed sealed clone remains blocked. Refresh keeps ignored files, detached or ahead bases, and bases with an operation in progress. | explicit_adoption_checks_origin_and_preserves_ignored_base_edits |

## Limits and evidence

The fixtures trust their private directory and use no credentials. Pattern checks cover synthetic examples only. Snapshotting uses two ordinary local commits when both versions differ. Their task branch can advance before publication. The source receives only a wip ref. The tests simulate lost persistence by rolling back individual marker fields and reopening the job manager. They do not cut power, interrupt Git internally, inject disk faults or reproduce a concurrent external writer. The reopening check is an input supplied by the caller. Recovery does not schedule background retries or poll task state.

Cleanup conservatively keeps other in-progress operations, unsupported merge modes, unrelated tracked edits during a merge, non-text names and worktrees with special files or more than 10,000 entries. It requires Git with merge-tree write-tree support and an intact AUTO_MERGE tree. The tests do not establish behavior across Git versions or operating systems. Retired-machine fallback, legacy snapshot names, stale Git registrations, scratch sweeping, live credentials, cross-owner adoption, broken config repair, mirror replacement and shared-object recovery remain gaps. No production removal is proposed.

Work started 2026-12-28 12:07:54 UTC. Implementation and seven test cases were ready for the coordinator at 12:12 UTC. The coordinating agent owns remote verification and run links. Outcomes are unverified until recorded there. The recovery agent ran no local builds, tests, lint or benchmark commands. Per-agent usage, cache split, billed time and cost are unknown.
