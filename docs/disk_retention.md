# Task folder retention under disk pressure

Assignment 110 extends the [disposable disk fixture](disk_cleanup.md). The comparison uses [disk_clean.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs#L203-L283), [live turns](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs#L2202-L2228) and [task locks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L244-L305) from the same public revision.

## Decisions

The previous planner checked each listed link against fixture flags. It lacked the supervisor's live lanes and could miss a CLI operation holding an actual lock file. The supervisor now adds its active lanes to the disk reading before starting the blocking pass. The lane's parent task and the claim's child task both count across bots. A main lane protects all of its owner's links. The same busy check also protects session worktrees and treats any lane of a departed bot as activity in that bot's data.

`src/disk_cleanup/folders.rs` ranks running above kept, kept above open and open above closed. A person's tree always counts as kept. For an idle bot, the task must first be closed for a cleanup error or give-up flag to count as kept. Only a listed folder with every link closed reaches cache discovery. The ordinary worktree retry request remains independent.

Before deleting a cache, the pass compares the original and refreshed sets of path, owner and task triples. A changed set retains the cache even if the new rows all describe closed tasks. That extra restriction is deliberate for the fixture's refresh hook. A new active lane on an unchanged set yields `in_use`. The pass takes nonblocking advisory locks under `workspace/tasks/.locks` in ascending order, one per distinct first SHA-256 byte of the exact workspace-relative path, encoded as two lowercase hexadecimal digits. It holds them through the final scan, publication checks and removal. Failed acquisition releases partial holds. Unsafe lock paths retain the cache.

## Test map

Run `cargo test --lib disk_cleanup::folders` and `cargo test --test disk_cleanup` in the coordinated GitHub-hosted Ubuntu 24.04 x64 job on a trusted revision. The first row is a unit test. The remaining cases are in `tests/disk_cleanup.rs`. All new and affected checks await hosted verification at handoff.

| Pinned test or behavior | Independent test |
|---|---|
| `folder_states_rank_running_over_kept_over_open_over_closed`, including reversed row order | `strongest_retention_reason_wins_in_any_row_order` |
| Person, abandoned cleanup, removed link on open task, unlisted folder, dirty or tracked cache, requested retry | `task_links_require_consensus_and_clean_checkout_and_retry_only_requested_links` |
| Subtask in parent's lane, late reviewer, main lane, missing row after planning and unrelated task control | `active_parent_subtask_reviewer_and_main_lane_protect_their_folders` |
| CLI step on a sibling, repeated path across owners, release of partial holds and retry after unlock | `cli_lock_on_a_sibling_blocks_removal_until_released` |
| Symlink in place of the lock directory | `redirected_cli_locks_keep_caches_and_do_not_create_external_files` on Unix |

The file lock test uses separate file descriptions in one process. No installed CLI or live account participates. The supervisor awaits the pass before its next claim. Late activity is injected deterministically in the disk tests. Concurrent owner checkout and task-lane mutex acquisition, maintenance marks across workers, a separate CLI process, concurrent path replacement, a live hub inventory refresh and non-Unix lock semantics remain unproved. The disk workspace is isolated from the jobs repository. Git publication and process holds still use fixture evidence.

## Contribution record

One delegated contributor worked on the disk modules and tests. The coordinator integrated the placement and supervisor changes. The first recorded checkpoint was 2026-12-28 15:54:40 UTC after reading the project guidance. Implementation reached documentation at 15:59 UTC. Exact start, compile, completion, waits, usage categories and cost are unknown. No local build, tests, formatting or lint ran for this assignment.
