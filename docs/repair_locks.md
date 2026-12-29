# Base configuration repair and Git locks

Assignment 165 compares the base configuration repair in [repositories.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/repositories.rs) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. All cases use disposable directories, file-only Git and synthetic identities.

## Contract

The pin rewrites a base's configuration when it cannot set its own remotes there. This fixture has one fixed configuration per repository and records its digest as a seal. An unsealed configuration was refused everywhere, with no way back except by hand. Explicit `repair` can now put the sealed text back. `heal`, `sync` and ordinary placement still refuse and write nothing.

1. Repair compares the base configuration with its seal. A match continues to the existing instruction repair. A missing seal, a missing or linked file, or forbidden Git metadata is refused.
2. Any `*.lock` file under `.git`, outside the object store, stops the restore. The message names the lock and says when it is at least 30 minutes old. Repair never removes another writer's lock.
3. Git parses a private copy outside the repository without following includes. An unreadable file, an include, or a format version other than 0 or 1 is refused.
4. A fresh clone of the sealed local mirror must reproduce the sealed text exactly. The digest alone cannot supply it.
5. Format version and every `extensions.*` value must match the sealed text. Any other key or additional value that the sealed text lacks is treated as an owner's edit and refused. The error does not print the key, which can contain an address. An adopted base must also keep its original origin.
6. Repair creates Git's own `config.lock`, compares the file with the text it inspected, saves that text as `tico-config-backup-*` and installs the sealed text by renaming the lock. File mode is kept. The result names the copy in `config_backup`.

The seal is never rewritten, and Git does not run in the base until the sealed text is back. Refs, index, stash, files and worktree registrations are not touched by the restore.

Replacing a whole checkout now holds `config.lock` from the last checks through the directory exchange. A late lock stops the replacement. An edit that finished earlier fails the seal check. The lock moves with the old checkout and is then removed from it.

## Evidence requested

These tests have not been compiled or run. All rows await coordinated hosted verification. Public cases are in `tests/repair_locks.rs`. Cases marked "unit" are in `src/jobs/repositories/repair/config/tests.rs`.

| Rewrite test | Exact pinned test | Scope |
| --- | --- | --- |
| `sealed_settings_return_without_touching_refs_index_stash_or_worktrees` | `unreadable_base_format_preserves_unpushed_branches_stash_index_files_and_worktrees` | A changed managed setting is restored around a local branch, stash, staged and unstaged versions, a loose file and a task worktree. |
| `unreadable_formats_extensions_and_includes_are_left_byte_for_byte` | `unreadable_base_format_preserves_unpushed_branches_stash_index_files_and_worktrees` | The malformed file stays unchanged. Also covers a missing file. |
| `unreadable_formats_extensions_and_includes_are_left_byte_for_byte` | `config_staging_keeps_all_extensions_and_refuses_unknown_formats` | Five extensions, versions 1 and 2 and two include forms are refused in place. |
| `unreadable_formats_extensions_and_includes_are_left_byte_for_byte` | `reftable_base_format_is_preserved_or_repair_is_refused` | Partial. An unsealed reftable setting is refused. No real reftable repository is created. |
| `recent_and_old_locks_are_named_and_left_for_a_person` | `unreadable_base_format_preserves_unpushed_branches_stash_index_files_and_worktrees` | Its lock refusal, extended to an old lock and a nested ref lock. |
| `lock_excludes_git_until_one_install_keeps_the_old_text_and_mode` (unit) | `base_config_repair_holds_gits_lock_until_atomic_install` | A real Git writer fails while the lock is held and succeeds after the install. |
| `late_lock_and_completed_edit_both_survive_a_refused_install` (unit) | `base_config_repair_preserves_late_git_locks_and_completed_edits` | Both orders of a competing writer. The pin's failed staging read has no equivalent because the text is already in memory. |
| `adopted_origin_must_match_before_other_settings_are_restored` | `malformed_adopted_base_config_keeps_the_original_instead_of_a_local_mirror_origin` | A malformed file and a changed origin stay in place. The seal is unchanged. |
| `completed_owner_edits_are_never_discarded` | No exact counterpart | New keys, a hook path and an added fetch value are kept. |
| `replacement_waits_for_the_config_lock_and_leaves_none_behind` | No exact counterpart | A lock present before replacement blocks it, and neither checkout keeps a lock afterwards. |
| `dropping_a_lost_lock_leaves_the_new_owners_file` (unit) | No exact counterpart | A lock name taken by another writer is neither installed nor removed. |
| `managed_turn_restores_only_with_repair_enabled_and_keeps_owner_settings` (unit) | No exact counterpart | Placement refuses drift by default, restores it with `repair_checkout` and still refuses an owner's setting. |

## Decisions and remaining gaps

- The pin retains unrelated owner settings and extensions while it updates its remotes. Here they block repair, because the seal cannot vouch for them. This is stricter and needs a person to resolve it.
- Comments and changed values of managed settings are replaced. The kept copy has the original text. Copies are never swept.
- `isolated_base_config_failure_refuses_before_creating_bot_controlled_scratch` is not covered. It needs two operating system users. The scratch directory here is in the runner's private metadata, not beside the base.
- A sealed base in reftable or SHA-256 format is untested.
- The lock scan is a snapshot. Only `config.lock` is held through a change. Writers that ignore Git locks, crashes and power loss are unproved. A crash during repair can leave `config.lock` for a person to remove, in the base or in the checkout set aside.
- If a later step fails after a successful restore, the error does not name the copy. It remains beside the configuration.
- The race inside a full replacement, after the clone and before the lock, has no injection point. The lock is tested directly instead.

## Integration

No new runtime hook, dependency or test registration is needed. `Jobs::worktree("repair")` and placement with `config.repair_checkout = true` already reach this code. Callers may show the optional `config_backup` field. Placement currently discards the repair result. The coordinator may add the pairs above to `scripts/coverage.py`.

No SQLite values are read or written here, so the integer conversion rule does not apply.

## Work record

One delegated contributor with no nested agents. The exact start was not recorded. Reading was in progress at 18:29 UTC on 2026-12-28. Source and cases were drafted by 18:32 UTC, followed by this document. There were no local builds, tests, lint or formatting. First successful compile, retries, model time, waits, cached and uncached input, output tokens and cost are unknown for this slice.
