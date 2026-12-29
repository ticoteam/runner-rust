# Preserving files beside a task checkout

Assignment 108 started on 2026-12-28 at 15:54 UTC. One delegated agent finished the implementation and nine cases at 15:58 UTC. No local builds, tests, lint or formatting ran. GitHub-hosted results are pending with the coordinator. Usage, cost and first compile time are unknown.

The [reference action contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L3467-L3631) puts preserved files in a sibling directory. The independent [worktree action](../src/jobs/worktrees.rs) uses [one naming and lookup module](../src/jobs/worktrees/kept.rs) for ignored files retained during removal and a plain folder displaced by restore. For example, an intervening `tasks/issue/lib` can become `tasks/issue/.left-behind/lib-20260304T050607Z`. The marker still lists workspace-relative `kept_folders`. A new checkout cannot target a preserved folder.

The label allows up to 40 ASCII letters, digits, dots, underscores and hyphens. Longer names and other characters use a sanitized 31-character prefix, a tilde and eight lowercase hexadecimal digits from FNV-1a over the original UTF-8 bytes. This keeps the semicolon available to Health as the note separator. A second move in the same UTC second gets suffix `-2`, then `-3` and so on. Any existing entry occupies its name.

Restore and removal that preserved files report the newest matching directory in `restore_source`. Restore also checks disk on a retry with an already present checkout. It orders by the UTC stamp then numeric counter, and ignores files and symlinks. A preexisting note follows the path, with the combined message limited to 100 characters. The [cleanup classifier](../src/disk_cleanup/inventory.rs) prevents a move into an ancestor subject to cache deletion.

## Evidence to collect on hosted runners

Each row is unverified. The first five map [the pinned tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L4795-L4882) to [unit cases](../src/jobs/worktrees/kept/tests.rs) or [disposable Git integration cases](../tests/kept_names.rs).

| Reference line or additional behavior | Rust test |
| --- | --- |
| 4795, full-width digits and malformed counters | `only_ascii_timestamp_directories_count` |
| 4815, shared long prefix and limited note | `long_names_keep_distinct_paths_and_the_note_fits` |
| 4839, literal name resembling an encoded label | `literal_hash_lookalike_cannot_claim_an_encoded_folder` |
| 4855, Health separator | `health_delimiters_and_unicode_are_encoded` |
| 4867, rebuildable ancestor | `rebuildable_ancestor_blocks_restore_before_any_move` |
| Numeric order through ten moves and the next second | `simultaneous_names_increment_and_sort_numerically` |
| Symlink holder and occupied names on Unix | `links_neither_redirect_nor_count_as_preserved_directories` |
| Reserved paths regardless of case | `a_new_checkout_cannot_target_saved_files` |
| Ignored files, whole-folder move, reopened registration without marker history | `preservation_notes_survive_reopening_without_marker_history` |

A 32-bit label can collide. The cases cover shared prefixes, separators and lookalikes without claiming uniqueness for all names. Lookup skips counters outside the unsigned 32-bit range. Previously recorded UUID paths remain in markers and are not migrated into sibling directories. The restart case simulates missing history and does not interrupt a real rename. Concurrent external writers, clock rollback, actual server truncation and Health rendering remain unverified. Existing conservative refusals for nested Git directories and non-text file names remain in force.
