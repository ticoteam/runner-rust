# Task checkout preservation

This record covers the original local commit and explicit task operations. Subsequent [managed main checkout publication](dirty_catchup.md) adds a file-only push and one retry after a stale push. Linked task publication remains unchanged.

The reference for this slice is [gittests.rs lines 816–1900 at c4cf6bd113](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L816-L1900). All examples use temporary sealed Git fixtures. They need no account, installed runner or external Git server.

## Behavior

On an eligible turn, `Checkout::commit_memory` rechecks the checkout identity, fixture seal, expected branch and Git operation state. It validates the complete set of changed files under `memory/` and `knowledge/` before asking Git to mark new paths as intent to add in a [temporary copy of the index](staged_memory.md). A path-limited commit reads those paths from disk. It preserves unrelated staged work, including deletions. The helper refuses partially staged memory files and replacements for staged memory deletions so both versions survive. It does no remote work.

The synthetic worktree operation `finish` accepts the usual registered checkout identity plus `run_id`. It commits changed memory with a run trailer unless `commit_memory` is false, then attempts to incorporate the sealed source's main branch. A failed catch-up leaves the memory commit available for retry. The separate `catch_up` operation skips the memory step. When an update is needed, staged paths block it. For divergent commits, Git computes the merge in its object store before touching the active checkout. The final fast-forward checks for untracked and ignored collisions and lets Git refuse overlapping tracked edits. Neither operation pushes, stashes or alters the task's original registration target.

## Evidence

Each case below awaits hosted execution. No local tests, build, lint or format checks ran in this slice. The targeted commands on the trusted public GitHub-hosted Ubuntu 24.04 job are `cargo test --locked --test task_preservation` and `cargo test --locked --lib memory_finish_rechecks_the_selected_checkout_after_the_turn`.

| Reference behavior or safety extension | Test | Coverage |
| --- | --- | --- |
| Staged deletion, staged version A with edited version B, commit scope and run trailer | `memory_commit_keeps_staged_delete_and_both_versions_of_unrelated_code` | Both memory folders, literal names, deletion, unrelated draft, retry |
| Stateless task writes | `stateless_and_ambiguous_memory_leave_the_index_alone` | Disabled memory and partially staged memory |
| Preflight refusal | `memory_preflight_rejects_unsafe_paths_before_staging_any_files` | Synthetic excluded filename, unchanged status |
| Dirty checkout and a later source update | `dirty_catch_up_preserves_work_and_includes_both_histories` | Unrelated tracked edit, two parents, no stash |
| Overlapping committed work | `a_merge_conflict_leaves_the_active_checkout_and_index_usable` | Original tip, edit, contents and index, no pending merge |
| Staged path diagnostic and ignored local file newly tracked upstream | `staged_paths_and_ignored_collisions_block_catch_up` | Both refusals, unchanged work and head |
| Active checkout ownership | `memory_finish_rechecks_the_selected_checkout_after_the_turn` | Main and linked worktrees, repeat call, detached HEAD refusal |

## Remaining differences

The explicit fixture catch-up uses a merge on divergence. It does not rebase, stamp earlier task commits, retry a rejected push or publish to main. The turn helper only records memory. Registered task checkouts still use the existing link and branch model. This slice does not implement automatic session creation, cap enforcement, low-disk selection, moved-agent cleanup, parking or work-in-progress recovery refs, busy-heal scheduling, or discarding a disposable memory pass. Existing closed-task snapshots and release checks have separate semantics. No crash, cross-platform, concurrent external writer or end-to-end provider parity claim follows from these tests.

## UTC record

One delegated contributor worked on this slice without further delegation. The exact start is unknown. At 2026-12-28 14:12 UTC the implementation decision was to use Git's path-limited commit and retain the existing closed-task cleanup contract. At 14:15 UTC the contributor handed off the memory helper, explicit fixture operations and targeted cases for hosted verification. Compile, test results, total usage and overall finish time are unknown here and belong in the coordinated run record.
