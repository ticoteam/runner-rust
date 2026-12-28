# Low-disk protections for scratch clones, late edits and locked fetches

Assignment 190 extends the [disk cleanup fixture](disk_cleanup.md), [eligibility checks](cleanup_eligibility.md) and [tree protections](cleanup_protections.md). The reference is [disk_clean.rs at c4cf6bd11319fd042c6d2156ad8bdc991ba35327](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs). New code is in `src/disk_cleanup/repository.rs`, with changes to `safety.rs`, `inventory.rs` and `src/disk_cleanup.rs`.

All paths live in a new temporary directory. Nothing here reads the host's processes, mounts or repositories, and no test starts a hub or opens a port. The only Git commands are the existing constructor's local ones.

## Behavior added

* **Credential folders.** In a scratch clone, the clone's own `credentials` folder may hold only folders and regular source files. Package metadata unpacked inside that folder used to excuse its contents. It no longer does. A package's own `credentials` folder is still accounted for by its manifest.
* **Linked paths.** A symlink no longer counts as credential source because of a name such as `credentials.py`. Any link inside a clone's `credentials` folder keeps the clone. Other harmless links still go with their tree.
* **Late edits.** A supplied publication verdict used to cover a finished task's checkout whatever happened to its files later. Every file outside untracked build output must now match what was seeded. A new, ignored, edited or deleted file keeps the cache and reports `unsaved_work`.
* **Linked checkouts.** When `.git` is a file with a `gitdir:` pointer, its own Git folder and the shared one are checked for locks and unfinished operations. A pointer that is empty, missing, linked, mounted or outside the fixture keeps the checkout.
* **Locked fetches.** `DiskCleanup::fetches()` returns a shared register of busy base clones. Cleanup holds a clone while recording its prune, and skips one that a fetch holds. It also skips a base clone with a `*.lock` file outside its object store.

Thresholds, age limits, ordering, report fields and fixture keys are unchanged. Placeholder `.git` text without a `gitdir:` pointer still relies on the supplied verdict.

## Test and pin map

The first eight tests are in `tests/cleanup_scratch.rs`. The rest are unit tests. Pinned names are from `disk_clean.rs`.

| Test | Pinned test | Match |
|---|---|---|
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `low_disk_removes_old_tico_checkouts_with_credential_source` | Partial. Three of the seven source names. |
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `an_untracked_credentials_json_keeps_a_tico_checkout` | Full |
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `a_bare_credentials_file_keeps_a_tico_checkout` | Full |
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `a_dot_credentials_json_keeps_a_tico_checkout` | Full |
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `an_auth_json_keeps_a_tico_checkout` | Full |
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `untracked_key_or_other_data_inside_source_credentials_keeps_the_checkout` | Full |
| `sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not` | `package_shaped_directories_do_not_exempt_auth_json` | Full |
| `a_package_does_not_excuse_files_inside_a_clones_credentials_folder` | None. The rule is in the pin's `walk_capped` and `secret_in`. | Independent |
| `links_named_like_credential_source_keep_a_scratch_clone` | `a_scratch_clone_holding_a_sign_in_or_a_link_into_a_denied_folder_stays` | Partial. Covers the link; adds two links by name. |
| `a_scratch_clone_goes_once_no_worktree_or_process_needs_it` | `a_fresh_held_or_still_linked_scratch_clone_stays` | Partial. No fresh, absolute, empty or symlinked registration case here. |
| `edits_after_the_verdict_keep_a_finished_checkouts_cache` | `a_checkout_holding_unsaved_work_keeps_even_its_caches` | Partial. The verdict is supplied and there is no unpushed commit. |
| `a_cache_git_would_still_show_stays` | `a_checkout_holding_unsaved_work_keeps_even_its_caches` | Partial. Real local index, narrowed ignore rule only. |
| `a_linked_checkout_with_git_underway_or_no_repository_keeps_its_cache` | None. `git_unfinished` applies to departed bots' checkouts in the pin. | Independent |
| `a_base_clone_being_fetched_is_not_pruned_until_the_fetch_ends` | `a_base_clone_whose_fetch_holds_its_lock_is_left` | Full for the register. Adds the pass itself and Git's own lock files. |
| `repository::tests::a_base_clone_has_one_user_at_a_time_and_others_are_unaffected` | `a_base_clone_whose_fetch_holds_its_lock_is_left` | Full |
| `repository::tests::git_lock_files_count_outside_the_object_store` | None | Independent |

Every result is pending. For the coordinator's trusted GitHub-hosted Ubuntu 24.04 x64 run, use `cargo test --locked --test cleanup_scratch` and `cargo test --locked --lib disk_cleanup`. The older `disk_cleanup` and `cleanup_protections` test targets should run too, since shared checks changed.

## Decisions that differ from the pin

* The pin runs `git worktree prune` whenever the sync lock is free. This version also waits for Git's own lock files. A stale lock therefore postpones pruning until someone removes it.
* Unfinished Git work in a linked checkout also keeps finished task caches and sessions here. The reported cause is `unsaved_work`, not `in_use`.
* As in the pin, an old scratch clone in the temp folder goes even with unpushed or ignored work, unless something in it is held, linked or named like a sign-in.

## Integration needed

No fetch in this repository takes the new register yet. Job fetches use a separate file lock named after the repository. Until the two are joined, only Git's own lock files protect a real fetch, and there is a gap before Git creates one. The prune itself is only recorded, so whoever runs it must hold the clone until it ends.

## Limits

Scratch clones are synthetic file trees, since the Git fixture constructor still refuses temp paths. Edits are compared with seeded text, so a checkout over 32,768 entries is kept. Registrations under a submodule's Git folder, or marked locked while their worktree is missing, are not treated specially. Writers racing the final check, real process discovery, stashes, side branches and non-Unix behavior remain unproved.

## Contribution record

One delegated contributor recorded UTC 2026-12-28 19:40:33 after reading the guidance, code and reference, and 19:42:16 after writing the code and tests. This document followed. No SQLite values are involved. No local build, test, lint or formatting command ran, so compilation and formatting are unverified. The exact start, first compile, hosted waits, token categories and cost are unknown.
