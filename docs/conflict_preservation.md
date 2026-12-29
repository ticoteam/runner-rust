# Preserving open Git merges

Assignment 133 started at approximately 2026-12-28 16:58:32 UTC. The first UTC reading was 16:59:22. Test and implementation drafts were ready at 17:03:50 UTC. One delegated agent worked on this assignment without nested agents. Usage, cost and cumulative agent time are unknown. No local builds, tests, formatting or lint ran. All nine tests in the nested conflict module passed in [Linux x64 debug at 036f49c](https://github.com/ticoteam/runner-rust/actions/runs/52406607949/job/162108042262). The inventory lists each case under its source file.

[aaeabec](https://github.com/ticoteam/runner-rust/actions/runs/52409848208) passed the malformed replay, recreated deletion and unrelated edit cases. [43c3a27](https://github.com/ticoteam/runner-rust/actions/runs/52410453631) also passed the parser unit test. Both runs failed in the separate [checkout drain test](checkout_turn.md#managed-wait-and-drain-follow-up).

This extends [Git recovery](git_recovery.md) for the [pinned worktrees.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs). At [036f49c](https://github.com/ticoteam/runner-rust/blob/036f49c52adf604e137bc0fbce643e0d942ce317/tests/git_recovery/conflict_preservation.rs), both plain and non-UTF-8 unrelated edits survived in `wip/link` after removal of an explicitly closed task. The test also read each task-side file and confirmed that incoming additions were absent. A credential-like edit or missing close confirmation preserved the checkout. The same run retained a new file at `gone`, a path the incoming side deleted.

## Cleanup decision

The managed checkout must pass the existing ownership, registration, lock and operation checks. Release cleanup leaves every open merge alone. For ordinary cleanup, Git replays the merge into its object store. Its full set of stage records must equal the unmerged index. The original `AUTO_MERGE` tree and replay may differ only on conflicted paths. The rest of the index must equal the original tree, including file modes. The comparisons use complete NUL-delimited path records with rename detection off.

Each conflict must have both sides, regular non-executable stages, readable text and conflict markers. Replay may give the incoming side a different label. Cleanup compares replay text allowing that label difference, then checks raw file hashes against the original tree, including labels and line endings. It also checks Unix executable bits independently of Git status. A staged resolution, an edited merge path, a recreated deletion, an ambiguous name or unsupported content leaves the merge open.

Before abort, only separate unstaged edits may differ from the original tree. After abort, the existing snapshot and backup path saves the task side and those edits. Final removal requires the saved tree to match every tracked file. A failure after abort can leave the checkout in place with the merge already aborted. The checks do not make external writes atomic with abort or removal.

## Test mapping

The `git_recovery` integration target includes this module. The [new cases](../tests/git_recovery/conflict_preservation.rs) share the [existing fixture](../tests/git_recovery.rs). Each creates disposable Git repositories, a local source and a registered linked checkout. For refusals the tests compare the branch, HEAD, MERGE_HEAD, index modes, stages and object IDs, file names, bytes and permissions, registration record and source branch refs. The success case reads raw bytes directly from the saved source ref.

| Pinned test in `worktrees::tests` | New case in `git_recovery` |
| --- | --- |
| `a_mid_merge_tree_with_untouched_conflicts_is_saved_and_removed` | `only_safe_unrelated_edits_are_saved_with_the_task_side` |
| `an_unrelated_unstaged_edit_that_is_not_utf8_is_saved_and_removed` | `only_safe_unrelated_edits_are_saved_with_the_task_side` |
| `a_conflict_resolved_by_hand_keeps_the_merge_and_the_worktree` | `manual_partial_and_complete_resolutions_stay_in_place` |
| `a_resolution_staged_beside_a_conflict_is_kept` | `manual_partial_and_complete_resolutions_stay_in_place` |
| `every_conflict_resolved_and_staged_with_the_merge_open_is_kept` | `manual_partial_and_complete_resolutions_stay_in_place` |
| `a_line_ending_only_edit_to_a_conflicted_file_is_kept` | `manual_partial_and_complete_resolutions_stay_in_place` |
| `a_resolution_taking_our_side_beside_a_conflict_is_kept` | `either_side_is_a_resolution_even_when_identical_to_a_parent` |
| `a_resolution_taking_main_beside_a_conflict_is_kept` | `either_side_is_a_resolution_even_when_identical_to_a_parent` |
| `a_modify_delete_conflict_without_markers_is_kept` | `missing_side_and_recreated_deletion_keep_the_merge` |
| `a_staged_deletion_paired_with_an_identical_addition_is_kept` | `added_deleted_and_literal_sibling_paths_keep_the_merge` |
| `a_staged_addition_the_merge_did_not_make_is_kept` | `added_deleted_and_literal_sibling_paths_keep_the_merge` |
| `an_unstaged_edit_to_a_path_the_merge_changed_is_kept` | `added_deleted_and_literal_sibling_paths_keep_the_merge` |
| `a_resolution_of_a_bracketed_name_beside_a_sibling_is_kept` | `added_deleted_and_literal_sibling_paths_keep_the_merge` |
| `a_staged_mode_change_on_a_path_the_merge_touched_is_kept` | `staged_and_hidden_disk_modes_are_preserved` on Unix |
| `a_conflict_edited_to_replacement_characters_over_invalid_stage_bytes_is_kept` | `invalid_stages_and_lossy_rewrites_stay_in_place` |
| `a_conflicted_file_that_is_not_utf8_is_kept` | `invalid_stages_and_lossy_rewrites_stay_in_place` |
| `a_merged_path_name_that_is_not_text_is_kept` | `ambiguous_merged_names_keep_the_merge` checks U+FFFD on all platforms and an invalid byte on Linux only. macOS APFS may refuse the raw name during creation. |
| `a_release_tree_mid_merge_is_kept_and_never_aborted` | `release_and_overlapping_operations_never_abort` |
| `another_operation_beside_a_merge_is_kept` | `release_and_overlapping_operations_never_abort` |

## Limits

The [pin at line 5886](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L5886) reads a full hexadecimal tree ID from the first line for Git exit 0 or 1. The [rewrite parser](../src/jobs/worktrees/merge_tree.rs) requests machine-readable NUL records with messages disabled. A clean result can feed memory catch-up. Only a conflict result with matching stages can permit an abort. Unsupported Git, invalid output or a missing stage list stops cleanup.

The [malformed replay test](../src/jobs/worktrees/late.rs) supplies a real linked checkout with altered replay output and compares the raw index, merge metadata, file contents, marker, branch and source refs after each refusal. The original output has to allow abort on that same checkout. The [recreated deletion case](../tests/git_recovery/conflict_preservation.rs) now includes binary content, an empty directory and a directory containing a draft. These are follow-ups to 036f49c. Old Git versions, missing `AUTO_MERGE`, non-Unix modes, custom merge drivers and simultaneous external writers remain untested here. The fixture compares Git executable state, without promising round trips for arbitrary POSIX metadata. Exact upstream error strings and the upstream abort flight event are outside this change. No feature removal is proposed.
