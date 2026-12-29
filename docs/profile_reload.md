# Profile changes during a run

Assignment 156. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, mainly `runner-rs/src/profiles.rs`, with the callers in `runner.rs`, `config.rs` and `login.rs`. This extends [synthetic profiles](profiles.md). Nothing here has been compiled, formatted or run. Hosted verification is pending.

## Behavior

**Reports.** The supervisor already rereads the registration on each maintenance pass and builds the profile report from it. A profile added or removed during a run appears in the next report. There is no minute cache as in the pin, so there is nothing to clear. A new managed test covers this.

**Reload.** `profiles::reload` takes the configuration from the previous read and returns the next one.

- An unreadable or invalid file returns the last good configuration.
- The hub address, capacity, screen setting and upload retry time stay as they were at start.
- A file naming another loopback hub supplies profiles, the default, assignments, login revisions and folder labels only.
- If the default profile was edited out by hand, the computer's own login is used. The file is not changed.
- `fresh` is false in all of these fallback cases. Login work edits the file, so it must wait until `fresh` is true.

The supervisor now uses this path.

**Removal.** `profiles::remove` and the login queue share one path.

- The default profile cannot be removed.
- Removal clears the profile's assignments and saves the registration before it deletes a folder.
- Only `profiles/<name>` beside the registration is deleted. A shared profile, a missing folder, a link at either level or a foreign folder is only unlisted.
- The queue still waits for confirmation and keeps the profile while another tool is signed in on it.

**Foreign folders.** A profile's `dir` may now be a relative label outside `profiles`, such as `elsewhere/guest`. It survives saves and is never opened. Absolute paths, `..`, empty parts and another profile's folder are still refused. Adding a profile over a foreign label moves it to `profiles/<name>` without its logins, since those stayed in the old folder.

**Sign-out windows.** Signing out drops that login's usage windows, usage limit and account. A late reading from the old login is refused. Other tools and profiles keep theirs. This already worked and now has a test. One gap is fixed: removal used to erase the login revision, so a profile listed again before the account snapshot reopened could inherit its old windows and limit. Removal now advances the revision and keeps it.

## Tests

All are in `tests/profile_reload.rs`. Pinned names are from the test module of the file shown.

| Rewrite test | Pinned test |
| --- | --- |
| `a_run_reports_profiles_added_and_removed_without_a_restart` | `a_profile_added_or_taken_out_is_reported_at_once_not_from_the_minute_cache` (`profiles.rs`), `a_profile_made_or_taken_out_while_running_counts_without_a_restart` (`runner.rs`) |
| `reload_takes_profile_edits_and_keeps_the_last_good_read` | `a_profile_made_or_taken_out_while_running_counts_without_a_restart` (`runner.rs`), `only_the_profile_keys_are_taken_from_a_fresh_read` (`config.rs`) |
| `a_default_edited_out_by_hand_falls_back_to_the_computer_login` | No single pinned test. Follows `select` in `profiles.rs` |
| `removal_deletes_only_the_runners_folder_and_never_the_default` | `a_removed_profile_leaves_runner_json_and_its_folder_but_not_the_default_or_a_foreign_folder` (`profiles.rs`) |
| `shared_missing_and_relabelled_folders_are_only_unlisted` | No single pinned test. Follows `tico_made` and `command` in `profiles.rs` |
| `a_link_in_place_of_a_folder_is_never_followed` | No single pinned test. Follows `tico_made` in `profiles.rs` |
| `queue_removal_keeps_a_folder_until_confirmed_and_its_last_login_leaves` | `remove_waits_for_tico_runs_alone_on_the_subscription_and_keeps_a_login_it_cannot_check` (`login_tests.rs`), confirmation and last login only |
| `sign_out_drops_the_windows_limit_and_account_of_that_login_only` | `a_signed_out_profile_forgets_its_account` (`profiles.rs`), `sign_out_and_switch_account_on_the_computers_own_codex_login` (`login_tests.rs`), window state only |
| `a_profile_removed_and_listed_again_starts_without_its_old_windows` | No single pinned test. Follows `forget_windows` in `profiles.rs` |

`rows_probed_while_a_sign_in_finished_are_not_kept` (`profiles.rs`) has no counterpart, because the rewrite keeps no probed rows. The late reading in the sign-out test covers the nearest risk.

The tests read no SQLite rows, so no integer conversion applies.

## Managed reload

Both supervisor reads and account layout checks use the last known registration during a broken edit. The login queue waits for a fresh read. The managed test writes a truncated file, requires the unchanged heartbeat, restores it and then removes the second profile. Listing preserves foreign labels.

## Limits

- The pin accepts absolute and home-relative folders and any hub address in an edited file. The rewrite accepts relative labels and loopback addresses only.
- Changing only a folder label does not start a new login. In the pin the folder is part of the session binding.
- A folder that cannot be deleted stays behind unlisted. The pin logs this. The rewrite returns false to the caller, and the queue report does not mention it.
- On Unix the runner compares the open folder identity before and after renaming it for removal. The replacement test covers a swap before cleanup. Concurrent moves of parent directories and changes within the same folder are outside that check.
- Provider logout, bot user ownership and emptying homes as that user are not modeled.
- A write between the final read and the atomic save can still be lost, as noted in [synthetic profiles](profiles.md).

## Work record

One delegated contributor worked on 2026-12-28. The first clock sample was 18:04:14 UTC, after the main source review. Code and tests were written by 18:08:17 UTC and this document followed. No nested agents, builds, tests, formatting or hosted jobs were run, and there were no human interventions. The exact start, model time, tokens, cost, first compile and hosted outcome are unknown.
