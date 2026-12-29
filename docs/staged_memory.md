# Preserving staged work during memory commits

The [two staged-work cases at the reference pin](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L1588-L1679) require a memory commit to leave an unrelated deletion staged and to preserve three distinct versions of a tracked file in HEAD, the index and the working tree. The [existing linked checkout case](task_preservation.md) already exercises both on success. This change adds base checkout and failure coverage.

## Decision

The helper reserves the checkout's Git index lock and copies the original index there. It retains the original timestamp because Git uses it when checking edits made in the same clock tick. Git reads and writes the copy through `GIT_INDEX_FILE`. A literal path list restricts the commit to validated changes in `memory/` and `knowledge/`. Git installs the commit on the current branch, then the helper renames the updated copy over the index. If the commit fails, the temporary copy is discarded. This keeps newly created files untracked on a failed attempt and preserves prior staging without a reset or stash.

A staged deletion may have a replacement that Git omits from ordinary status output because the new file is ignored. A path-limited commit reads the file from disk. The helper now refuses that combination before adding anything, leaving the staged deletion and the draft available for review.

## Synthetic evidence

Only temporary sealed fixture repositories participate. The tests use the existing fixture process environment and need no network service. All outcomes below await verification on trusted public GitHub-hosted Ubuntu 24.04 workers.

| Test | Observable outcome under test |
| --- | --- |
| `memory_commit_keeps_staged_delete_and_both_versions_of_unrelated_code` | Linked checkout retains the unrelated deletion, staged and edited versions, and an untracked draft. Only the two memory folders enter the commit. |
| `staged_memory_retry_preserves_the_base_index_and_working_copy` | A synthetic main branch lock prevents the update. The original index bytes and HEAD survive. A retry commits both a staged fact and a new lesson exactly once, leaving the unrelated deletion and both code edits intact. |
| `staged_memory_deletion_never_commits_an_ignored_replacement` | A linked checkout refuses the hidden replacement. Moving the draft aside allows a retry to record the intended deletion and a separate new note. |
| `stateless_and_ambiguous_memory_leave_the_index_alone` and `memory_finish_rechecks_the_selected_checkout_after_the_turn` | Existing refusal, branch identity and repeat-call checks remain applicable. |

The targeted hosted commands are `cargo test --locked --lib staged_memory`, `cargo test --locked --test task_preservation` and `cargo test --locked --lib memory_finish_rechecks_the_selected_checkout_after_the_turn`.

## Limits and timing

The copy requires a regular index up to 20,000,000 bytes and adds file I/O even on an unchanged turn. The branch update and index rename are separate operations. A crash or failed rename after the branch moves can require reconciliation. External working-tree races, forced termination, cross-platform behavior and recovery from stale lock files remain unverified. No publication, remote synchronization, held-path exclusions or disposable pass cleanup was added in this slice.

Assignment 107 used one delegated contributor with no further delegation. The first recorded observation was 2026-12-28 15:45:17 UTC. The decision to protect failed commits followed review of the existing success cases at 15:46 UTC. Source and test handoff was at 15:48 UTC. No local build or verification ran. Exact model usage, cost, waits, first compile and hosted outcomes are unknown here.
