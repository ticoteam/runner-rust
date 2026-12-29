# Low-disk cache and tree protections

Assignment 144 extends the [disk cleanup fixture](disk_cleanup.md), [eligibility checks](cleanup_eligibility.md) and [package rules](package_cleanup.md). The reference is [disk_clean.rs at c4cf6bd11319fd042c6d2156ad8bdc991ba35327](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs). The code is in `src/disk_cleanup/protected.rs`, `src/disk_cleanup/boundaries.rs` and changes to its neighbors.

Every path, mount row, open file and publication verdict is synthetic and lives in a new temporary directory. Nothing reads the host's mount table or process list.

## Behavior added

* **Links.** Any symlink used to keep its whole tree, so an ordinary `node_modules/.bin` blocked cleanup. A link now goes with its tree unless its own name is suspicious or its target is, holds or sits inside a protected place. The check covers the target as written and as resolved through other links in the fixture. A loop or unreadable link keeps the tree. Links are never followed for removal, and a target changed after planning keeps the tree.
* **Protected places.** The pinned home sign-in, credential and browser paths and the fixture's `keep` list are compared without regard to case. A direct match reports `protected`.
* **Package names.** In a cache, a token or key name inside an unpacked package no longer needs a checksum. Sign-in names still do. In temp trees, `cookies` and `credentials` folders are allowed when package metadata accounts for them.
* **Mounts.** `mount_table` accepts synthetic mountinfo text with octal escapes. A mount inside a candidate keeps it. A damaged table keeps everything in the fixture. The workspace may itself be a mount.
* **Open files.** A process working in a task or data folder keeps the caches beneath it. One sitting in `workspace` or `workspace/tasks` no longer blocks every candidate.
* **Mixed departed folders.** Published checkouts can go individually when the rest of the folder stays. A kept checkout or bare repository keeps everything nested in it. Tracked files with credential names do not keep a published checkout.

## Pin and test map

Integration tests are in `tests/cleanup_protections.rs`. Unit tests are named with their module. Run `cargo test --locked --test cleanup_protections`, `cargo test --locked --test disk_cleanup` and `cargo test --locked --lib disk_cleanup` on the trusted standard GitHub-hosted Ubuntu 24.04 x64 workflow. All results were pending at handoff.

| Pinned test in `disk_clean.rs` | Independent test | Match |
|---|---|---|
| `symlinks_out_of_the_workspace_are_never_followed_or_removed` | `caches_with_ordinary_links_go_and_their_targets_stay`, `a_cache_or_link_replaced_after_planning_stays` | Full for the listed cases |
| `the_denylist_refuses_every_sign_in_credential_browser_and_runner_folder` | `protected::tests::private_folders_are_refused_from_above_within_and_in_any_case`, `runner_state_inside_a_candidate_keeps_it_in_any_case` | Partial. The fixture has fixed temp and home roots. |
| `a_relative_keep_path_is_resolved_and_still_protected` | `runner_state_inside_a_candidate_keeps_it_in_any_case` | Partial. Dots are resolved in fixture paths, not against a working directory. |
| `the_runners_state_is_never_a_candidate` | `runner_state_inside_a_candidate_keeps_it_in_any_case` | Full |
| `a_tree_holding_a_credential_name_or_a_link_into_a_denied_folder_is_never_planned_or_removed` | `links_leading_to_private_or_runner_folders_keep_the_cache`, `package_files_named_for_tokens_go_and_sign_ins_beside_them_stay` | Partial. A sample of names is used. |
| `a_packages_own_token_or_pem_file_does_not_keep_its_cache_but_a_sign_in_inside_one_does` | `package_files_named_for_tokens_go_and_sign_ins_beside_them_stay`, `safety::tests::package_containers_need_a_package_between_them_and_the_file` | Full for the listed cases |
| `package_archives_named_for_tokens_go_but_exact_secrets_beside_them_stay` | `package_files_named_for_tokens_go_and_sign_ins_beside_them_stay` | Partial. Wheel archive only. |
| `temp_checkouts_and_standalone_virtual_envs_with_installed_packages_go` | `installed_package_folders_named_like_sign_ins_do_not_keep_temp_trees` | Partial. Adds unlisted folder controls. |
| `a_size_keeps_a_tree_under_a_mount_point_of_the_same_volume_or_with_a_folder_it_cannot_read` | `mount_table_keeps_only_trees_with_a_mount_inside`, `damaged_unplaced_or_late_mounts_keep_the_tree`, `boundaries::tests::mount_table_decodes_octal_paths_and_rejects_damaged_rows` | Partial. The unreadable folder is untested. |
| `nothing_on_another_volume_or_under_a_mount_point_is_planned_or_removed` | `damaged_unplaced_or_late_mounts_keep_the_tree` | Partial. Devices are simulated. |
| `home_caches_on_the_allowlist_go_when_unheld_and_stay_when_held`, `a_tico_checkout_opened_after_planning_stays` | `a_process_in_the_checkout_keeps_its_cache_but_one_in_a_shared_parent_does_not`, `boundaries::tests::holds_reach_the_owning_folder_but_not_shared_parents` | Partial. Open paths are supplied. |
| `a_checkout_that_stays_keeps_the_published_one_inside_it`, `a_bare_repository_in_a_departed_bots_folder_outlives_the_checkouts_beside_it` | `published_checkouts_leave_a_mixed_folder_and_what_needs_them_stays` | Partial. Publication is supplied. |
| `orphan_data_reclaims_clean_nested_git_and_keeps_dirty_stashed_or_ignored` | `published_checkouts_leave_a_mixed_folder_and_what_needs_them_stays`, `tracked_credential_source_does_not_keep_a_published_checkout`, `a_folder_can_finish_after_an_earlier_pass_took_its_checkout` | Partial. No stash or side branch evidence. |
| `a_departed_bot_that_returns_or_starts_a_git_step_during_the_check_keeps_its_checkout` | `a_planned_checkout_stays_when_its_bot_returns_or_it_stops_being_one` | Partial. Covers one checkout in a mixed folder. |
| `a_walk_past_its_entry_cap_or_with_an_unread_folder_keeps_the_tree` | `safety::tests::entry_cap_keeps_a_tree_the_scan_could_not_finish` | Partial. The unreadable folder is untested. |

## Decisions that differ from the pin

* The pin consults the mount table for session sizes only. The rewrite applies it to every candidate.
* A process working in a finished task's checkout keeps its caches here. The pin checks only paths beneath the cache.
* Any checkout that borrows Git objects keeps all checkouts in its data folder. The pin requires the borrower to be one that stays.
* A link inside a published checkout or session keeps it, because the synthetic verdict covers files only.
* When a whole folder fails its last check, its checkouts wait for the next pass. The pin tries them in the same pass.

## Limits

A path outside the fixture that leads back in through an outside link is not detected, since nothing outside is inspected. Real mounts, device changes, `/proc`, foreign ownership, stashes, side branches, linked Git directories and writers racing the final scan remain unproved. Reported causes are coarser than the pin's: `unsaved_work` also covers unpushed, stashed and ignored files, and `git_checkout` covers bare repositories. Some extra folder names such as `.claude` still keep temp and cache trees that the pin would clear.

Setup of disposable checkouts now dates empty Git folders too. They previously carried the real time and would have looked recent once the real date approached the fixed test clock in January 2027.

## Contribution record

One delegated contributor recorded UTC 2026-12-28 17:34:20 after reading the guidance and 17:41:15 after writing the code and tests. Review and this document followed. No SQLite values are involved. No local build, test, lint or formatting command ran, so formatting and compilation are unverified. Exact start and finish, first compile, hosted waits, token categories and cost are unknown.
