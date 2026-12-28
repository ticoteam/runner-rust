# Worktree release and interrupted cleanup

Work began on 2026-12-28 at 13:11 UTC. Implementation and the first five tests were ready at 13:15 UTC. One delegated agent handled this change. [The five cases passed at cf4c330](https://github.com/ticoteam/runner-rust/actions/runs/52303317163). No local build, formatting, lint or test run was performed. Agent usage and cost are unknown.

This extends [Git recovery](git_recovery.md). The pinned [worktree implementation](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs) defines inspection, release and missing-folder behavior. Existing tests in `git_recovery.rs` already exercise explicit clone adoption, ignored notes moved aside and restart after a completed removal.

## Behavior and decisions

* A missing checkout can leave a Git registration after the directory disappears. Explicit `restore` and `remove` locate that entry by its reverse path, verify the managed base and branch, reject locks and ongoing Git operations and compare its index to HEAD. Git removes just the matching registration. This keeps other tasks' missing checkouts and staged edits intact. A restart with an existing checkout in the removing phase can cancel removal through `restore` after verification.
* For an open task, call `Jobs::worktree("remove", …)` with `release` true and `task_closed` false. A busy task or an explicit false `closed` or `still_closed` blocks removal. Release requires no unsaved changes or non-generated ignored files. It creates no commit or backup and never aborts a merge. It checks the sealed local source's main and task branches directly. Reachable commits and equivalent patches qualify. Unpublished merges block release. A backup or a stale remote-tracking branch alone cannot establish publication.
* Inspection reports `ahead` and `behind` against the fetched task branch. Without it, `ahead` counts commits outside fetched origin branches excluding backups and `behind` is zero. `dirty_files` counts ordinary porcelain rows. The existing `dirty` flag includes ignored files. Ordinary closed-task cleanup retains its separate backup check against the fetched main branch.

## Synthetic evidence

All rows target `tests/worktree_lifecycle.rs` and disposable local Git fixtures.

| Test | Behavior | Outcome |
| --- | --- | --- |
| `missing_checkout_recovery_spares_other_registrations_and_restores_the_local_tip` | Interrupted removal, unrelated stale index, direct restore after external deletion, local tip retained | Passed |
| `missing_checkout_with_a_lock_or_staged_edits_is_kept` | Lock refusal and index preservation across a restart | Passed |
| `interrupted_release_can_be_cancelled_without_losing_new_edits` | Interrupted removal with edits, ignored files, separate dirty counts, clean release | Passed |
| `release_requires_publication_even_after_backup_and_a_stale_fetch` | Unpublished head, backup exclusion, deleted source branch, fresh publication | Passed |
| `published_patch_after_a_rebase_allows_release` | Diverged branch counts, equivalent patch, late refusal and retry | Passed |

## Remaining gaps

Tests simulate persistent restart states. Killing Git during individual index or registration writes, filesystem races with outside writers and partial metadata loss remain unproved. Malformed metadata can block recovery. Release requires a single source branch to cover all changes. Publication split across several branches, custom upstreams, non-main defaults and a dedicated unpublished merge case need separate evidence. The runner still uses synthetic task closure signals and local sources. Live accounts, automatic polling, task scratch sweeping, retired-machine fallback and migration of legacy registrations remain outside this change.
